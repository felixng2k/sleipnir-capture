use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Write};
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use ashpd::desktop::{ResponseError, file_chooser::SelectedFiles};
use sleipnir_capture::image::Image;
use sleipnir_capture::settings::{LocalDateTime, SaveOptions, Settings};

use super::Result;

pub fn save(image: &Image, settings: &SaveOptions, config_dir: &Path) -> Result<Option<PathBuf>> {
    let fallback = || pictures_dir().or_else(|| std::env::current_dir().ok());
    let directory = settings
        .folder(config_dir, fallback)?
        .ok_or("No valid save directory.")?;
    let date = Command::new("date")
        .env("LC_ALL", "C")
        .arg("+%Y %m %d %H %M %S")
        .output()?;
    if !date.status.success() {
        return Err("Could not read the local date.".into());
    }
    let fields = std::str::from_utf8(&date.stdout)?
        .split_whitespace()
        .map(str::parse)
        .collect::<std::result::Result<Vec<u16>, _>>()?;
    let [year, month, day, hour, minute, second] = fields.as_slice() else {
        return Err("Could not read the local date.".into());
    };
    let name = settings.filename(LocalDateTime {
        year: *year,
        month: *month,
        day: *day,
        hour: *hour,
        minute: *minute,
        second: *second,
    })?;
    let selected = match pollster::block_on(portal_save(&directory, &name)) {
        Ok(selected) => selected,
        Err(ashpd::Error::Portal(ashpd::PortalError::Cancelled(_))) => None,
        Err(error) if portal_unavailable(&error) => {
            eprintln!("SleipnirCapture: File chooser portal unavailable: {error}");
            zenity_save(&directory.join(name))?
        }
        Err(error) => return Err(error.into()),
    };
    let Some(mut path) = selected else {
        return Ok(None);
    };
    if !path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("png"))
    {
        let mut name = path.into_os_string();
        name.push(".png");
        path = PathBuf::from(name);
    }
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(|error| io::Error::other(format!("{}: {error}", path.display())))?;
    if let Err(error) = image.write_png(file) {
        let _ = fs::remove_file(&path);
        return Err(error.into());
    }
    Ok(Some(path))
}

async fn portal_save(
    directory: &Path,
    name: &str,
) -> std::result::Result<Option<PathBuf>, ashpd::Error> {
    let request = SelectedFiles::save_file()
        .title("Save PNG")
        .current_name(name)
        .current_folder(directory)?
        .send()
        .await?;
    match request.response() {
        Ok(files) => {
            let uri = files.uris().first().ok_or(ashpd::Error::NoResponse)?;
            let path = uri.to_file_path().map_err(|()| {
                ashpd::Error::IO(io::Error::other(
                    "The file chooser returned a non-local location.",
                ))
            })?;
            Ok(Some(path))
        }
        Err(ashpd::Error::Response(ResponseError::Cancelled))
        | Err(ashpd::Error::Portal(ashpd::PortalError::Cancelled(_))) => Ok(None),
        Err(error) => Err(error),
    }
}

fn portal_unavailable(error: &ashpd::Error) -> bool {
    use ashpd::zbus::Error as BusError;
    use ashpd::zbus::fdo::Error as FdoError;
    let bus = match error {
        ashpd::Error::PortalNotFound(_) | ashpd::Error::Response(ResponseError::Other) => {
            return true;
        }
        ashpd::Error::Zbus(error) | ashpd::Error::Portal(ashpd::PortalError::ZBus(error)) => error,
        _ => return false,
    };
    match bus {
        BusError::Address(_) | BusError::InputOutput(_) => true,
        BusError::MethodError(name, _, _) => matches!(
            name.as_str(),
            "org.freedesktop.DBus.Error.ServiceUnknown"
                | "org.freedesktop.DBus.Error.NameHasNoOwner"
                | "org.freedesktop.DBus.Error.UnknownMethod"
                | "org.freedesktop.DBus.Error.UnknownInterface"
        ),
        BusError::FDO(error) => matches!(
            error.as_ref(),
            FdoError::ServiceUnknown(_)
                | FdoError::NameHasNoOwner(_)
                | FdoError::UnknownMethod(_)
                | FdoError::UnknownInterface(_)
        ),
        _ => false,
    }
}

fn zenity_save(suggested: &Path) -> Result<Option<PathBuf>> {
    let mut filename = std::ffi::OsString::from("--filename=");
    filename.push(suggested);
    let choice = Command::new("zenity")
        .args(["--file-selection", "--save", "--title=Save PNG"])
        .arg(filename)
        .output()
        .map_err(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                io::Error::other(
                    "No desktop file chooser is available. Enable the file chooser portal or install zenity.",
                )
            } else {
                error
            }
        })?;
    if !choice.status.success() {
        if choice.status.code() == Some(1) && choice.stdout.is_empty() {
            return Ok(None);
        }
        return Err(format!(
            "Save dialog failed: {}",
            String::from_utf8_lossy(&choice.stderr)
        )
        .into());
    }
    let mut bytes = choice.stdout;
    if bytes.last() == Some(&b'\n') {
        bytes.pop();
    }
    if bytes.is_empty() {
        return Ok(None);
    }
    Ok(Some(PathBuf::from(std::ffi::OsString::from_vec(bytes))))
}

pub fn open_editor(image: &Image, settings: &Settings, config_dir: &Path) -> Result<()> {
    let editor = settings
        .editor
        .configured_executable(config_dir)
        .ok_or("Set [editor].path in config.toml to an image editor to use E.")?;
    let timestamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let folder = std::env::temp_dir().join(format!(
        "sleipnir-capture-{}-{timestamp}",
        std::process::id()
    ));
    DirBuilder::new().mode(0o700).create(&folder)?;
    let path = folder.join("SleipnirCapture.png");
    let launched = (|| -> Result<_> {
        image.write_png(fs::File::create(&path)?)?;
        Ok(Command::new(&editor).arg(&path).spawn()?)
    })();
    match launched {
        Ok(child) => {
            wait_for_child(child);
            Ok(())
        }
        Err(error) => {
            let _ = fs::remove_file(&path);
            let _ = fs::remove_dir(&folder);
            Err(format!("Could not open {}: {error}", editor.display()).into())
        }
    }
}

pub fn open_config(path: &Path) -> Result<()> {
    let child = Command::new("xdg-open").arg(path).spawn()?;
    wait_for_child(child);
    Ok(())
}

fn wait_for_child(mut child: std::process::Child) {
    std::thread::spawn(move || {
        let _ = child.wait();
    });
}

pub fn toggle_autostart(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Ok(()) => return Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    let exe = std::env::current_exe()?;
    let exe = exe
        .to_str()
        .filter(|path| !path.contains('=') && !path.chars().any(char::is_control))
        .ok_or("The executable path cannot be used in a desktop launcher.")?;
    let mut exec = String::from("\"");
    for ch in exe.chars() {
        // Desktop files decode string escapes before decoding the quoted Exec argument.
        match ch {
            '\\' => exec.push_str(r"\\\\"),
            '"' | '$' | '`' => {
                exec.push_str(r"\\");
                exec.push(ch);
            }
            '%' => exec.push_str("%%"),
            _ => exec.push(ch),
        }
    }
    exec.push('"');
    fs::create_dir_all(path.parent().expect("autostart parent"))?;
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    let result = writeln!(
        file,
        "[Desktop Entry]\nType=Application\nName=SleipnirCapture\nExec={exec}\nTerminal=false"
    );
    drop(file);
    if let Err(error) = result {
        let _ = fs::remove_file(path);
        return Err(error.into());
    }
    Ok(())
}

fn pictures_dir() -> Option<PathBuf> {
    let folder = Command::new("xdg-user-dir")
        .arg("PICTURES")
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .map(|path| PathBuf::from(path.trim_end_matches('\n')));
    folder.filter(|path| path.is_dir()).or_else(|| {
        std::env::var_os("HOME")
            .map(|home| PathBuf::from(home).join("Pictures"))
            .filter(|path| path.is_dir())
    })
}
