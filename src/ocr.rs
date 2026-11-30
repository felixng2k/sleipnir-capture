//! Portable OCR package contract and model lifetime shared by desktop backends.

use std::ffi::c_void;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::image::Image;

pub const IDLE_TIMEOUT: Duration = Duration::from_secs(120);
pub const ABI_VERSION: u32 = 1;
pub const GET_API: &[u8] = b"sleipnir_ocr_get_api\0";

// Keep this in sync with ocr-plugin/ocr_api.h. The caller owns pixels and the
// plugin owns the returned bytes until the next call or destruction.
#[repr(C)]
pub struct Api {
    pub create: unsafe extern "C" fn(*const u8, usize) -> *mut c_void,
    pub recognize:
        unsafe extern "C" fn(*mut c_void, *const u8, i32, i32, *mut *const u8, *mut usize) -> i32,
    pub destroy: unsafe extern "C" fn(*mut c_void),
}

pub type GetApi = unsafe extern "C" fn(u32) -> *const Api;

pub fn package(executable_directory: &Path, library: &str) -> Option<PathBuf> {
    let directory = executable_directory.join("ocr");
    let library = directory.join(library);
    (library.is_file() && directory.join("models").is_dir()).then_some(library)
}

pub trait Engine {
    fn recognize(&mut self, image: &Image) -> io::Result<String>;
}

pub struct Worker {
    requests: Option<Sender<(PathBuf, Image)>>,
    results: Receiver<io::Result<String>>,
    thread: Option<JoinHandle<()>>,
}

impl Worker {
    pub fn start<E: Engine + 'static>(
        load: impl Fn(&Path) -> io::Result<E> + Send + 'static,
        notify: impl Fn() + Send + 'static,
    ) -> io::Result<Self> {
        Self::start_with_timeout(IDLE_TIMEOUT, load, notify)
    }

    fn start_with_timeout<E: Engine + 'static>(
        idle: Duration,
        load: impl Fn(&Path) -> io::Result<E> + Send + 'static,
        notify: impl Fn() + Send + 'static,
    ) -> io::Result<Self> {
        let (requests, jobs) = mpsc::channel::<(PathBuf, Image)>();
        let (completed, results) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("capture-ocr".into())
            .spawn(move || {
                let mut engine = None;
                loop {
                    let (path, image) = match jobs.recv_timeout(idle) {
                        Ok(job) => job,
                        Err(RecvTimeoutError::Disconnected) => break,
                        Err(RecvTimeoutError::Timeout) => {
                            engine = None;
                            let Ok(job) = jobs.recv() else { break };
                            job
                        }
                    };
                    let result = (|| {
                        if engine.is_none() {
                            engine = Some(load(&path)?);
                        }
                        engine.as_mut().expect("loaded engine").recognize(&image)
                    })();
                    drop(image);
                    if completed.send(result).is_err() {
                        break;
                    }
                    notify();
                }
            })?;
        Ok(Self {
            requests: Some(requests),
            results,
            thread: Some(thread),
        })
    }

    pub fn submit(&self, library: PathBuf, image: Image) -> io::Result<()> {
        self.requests
            .as_ref()
            .expect("active OCR worker")
            .send((library, image))
            .map_err(|_| io::Error::other("The OCR worker stopped."))
    }

    pub fn result(&self) -> Option<io::Result<String>> {
        self.results.try_recv().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worker_reuses_engine_then_releases_and_reloads_it() {
        struct TestEngine(Sender<&'static str>);

        impl Engine for TestEngine {
            fn recognize(&mut self, image: &Image) -> io::Result<String> {
                assert_eq!(image.pixels, [0x123456]);
                self.0.send("recognized").unwrap();
                Ok("繁體中文".into())
            }
        }

        impl Drop for TestEngine {
            fn drop(&mut self) {
                self.0.send("unloaded").unwrap();
            }
        }

        let (send, events) = mpsc::channel();
        let worker = Worker::start_with_timeout(
            Duration::from_millis(100),
            move |_| {
                send.send("loaded").unwrap();
                Ok(TestEngine(send.clone()))
            },
            || {},
        )
        .unwrap();
        let submit = || {
            worker
                .submit(
                    PathBuf::from("plugin"),
                    Image {
                        width: 1,
                        height: 1,
                        pixels: vec![0x123456],
                    },
                )
                .unwrap();
        };
        let next = || events.recv_timeout(Duration::from_secs(5)).unwrap();
        submit();
        submit();
        for event in ["loaded", "recognized", "recognized", "unloaded"] {
            assert_eq!(next(), event);
        }
        for _ in 0..2 {
            assert_eq!(worker.result().unwrap().unwrap(), "繁體中文");
        }
        submit();
        assert_eq!(next(), "loaded");
        assert_eq!(next(), "recognized");
        drop(worker);
        assert_eq!(next(), "unloaded");
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.requests.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
