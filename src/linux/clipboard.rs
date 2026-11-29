use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::process::{Command, Stdio};

use sleipnir_capture::image::Image;
use x11rb::connection::Connection;
use x11rb::protocol::{Event, xproto::*};
use x11rb::wrapper::ConnectionExt as _;
use x11rb::{COPY_DEPTH_FROM_PARENT, NONE};

use super::{Result, idle};

const CHUNK: usize = 60 * 1024;

x11rb::atom_manager! {
    Atoms: AtomCookies {
        CLIPBOARD, TARGETS, TIMESTAMP, INCR,
        PNG: b"image/png",
        BMP: b"image/bmp",
        X_BMP: b"image/x-bmp",
        MS_BMP: b"image/x-MS-bmp",
    }
}

pub fn publish(image: &Image) -> Result<()> {
    let mut child = Command::new(std::env::current_exe()?)
        .arg("--clipboard-owner")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let sent = (|| -> io::Result<()> {
        let mut input = io::BufWriter::new(child.stdin.take().expect("clipboard input"));
        input.write_all(&image.width.to_le_bytes())?;
        input.write_all(&image.height.to_le_bytes())?;
        for &pixel in &image.pixels {
            input.write_all(&pixel.to_le_bytes())?;
        }
        input.flush()?;
        child
            .stdout
            .take()
            .expect("clipboard acknowledgement")
            .read_exact(&mut [0])?;
        Ok(())
    })();
    if sent.is_err() {
        let _ = child.kill();
    }
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    sent?;
    Ok(())
}

pub fn serve() -> Result<()> {
    let input = io::stdin().lock();
    let mut input = io::BufReader::new(input);
    let mut read_number = || -> io::Result<i32> {
        let mut bytes = [0; 4];
        input.read_exact(&mut bytes)?;
        Ok(i32::from_le_bytes(bytes))
    };
    let width = read_number()?;
    let height = read_number()?;
    let count = width
        .checked_mul(height)
        .filter(|&n| width > 0 && height > 0 && n <= 128 * 1024 * 1024)
        .ok_or("Invalid clipboard image dimensions.")?;
    let mut pixels = Vec::new();
    pixels.try_reserve_exact(count as usize)?;
    for _ in 0..count {
        pixels.push(read_number()? as u32);
    }
    let mut image = Some(Image {
        width,
        height,
        pixels,
    });
    let (conn, screen) = x11rb::connect(None)?;
    let root = conn.setup().roots[screen].root;
    let window = conn.generate_id()?;
    let atoms = Atoms::new(&conn)?.reply()?;
    conn.create_window(
        COPY_DEPTH_FROM_PARENT,
        window,
        root,
        0,
        0,
        1,
        1,
        0,
        WindowClass::INPUT_OUTPUT,
        0,
        &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
    )?
    .check()?;
    conn.change_property8(
        PropMode::REPLACE,
        window,
        atoms.TIMESTAMP,
        AtomEnum::INTEGER,
        &[0],
    )?
    .check()?;
    let timestamp = loop {
        if let Event::PropertyNotify(event) = conn.wait_for_event()? {
            break event.time;
        }
    };
    conn.set_selection_owner(window, atoms.CLIPBOARD, timestamp)?
        .check()?;
    if conn.get_selection_owner(atoms.CLIPBOARD)?.reply()?.owner != window {
        return Err("Could not take ownership of the X11 clipboard.".into());
    }
    io::stdout().write_all(&[1])?;
    io::stdout().flush()?;

    let mut png = None;
    let mut bmp = None;
    let mut pending = HashMap::<(Window, Atom), (Atom, usize)>::new();
    let mut owns_clipboard = true;
    let mut compact_due = Some(idle::deadline());
    while owns_clipboard || !pending.is_empty() {
        let deadline = if pending.is_empty() || !owns_clipboard {
            compact_due
        } else {
            None
        };
        let Some(event) = idle::next_event(&conn, deadline)? else {
            if !owns_clipboard {
                break;
            }
            let mut encoded = Vec::new();
            if png.is_none() {
                image
                    .as_ref()
                    .expect("uncompressed clipboard")
                    .write_png(&mut encoded)?;
                png = Some(encoded);
            }
            image = None;
            bmp = None;
            compact_due = None;
            idle::trim();
            continue;
        };
        match event {
            Event::SelectionClear(_) => {
                owns_clipboard = false;
                compact_due = Some(idle::deadline());
            }
            Event::DestroyNotify(event) => pending.retain(|&(window, _), _| window != event.window),
            Event::SelectionRequest(request) if owns_clipboard => {
                let property = if request.property == NONE {
                    request.target
                } else {
                    request.property
                };
                let target = request.target;
                let result = if target == atoms.TARGETS {
                    conn.change_property32(
                        PropMode::REPLACE,
                        request.requestor,
                        property,
                        AtomEnum::ATOM,
                        &[
                            atoms.TARGETS,
                            atoms.TIMESTAMP,
                            atoms.PNG,
                            atoms.BMP,
                            atoms.X_BMP,
                            atoms.MS_BMP,
                        ],
                    )?
                    .check()
                } else if target == atoms.TIMESTAMP {
                    conn.change_property32(
                        PropMode::REPLACE,
                        request.requestor,
                        property,
                        AtomEnum::INTEGER,
                        &[timestamp],
                    )?
                    .check()
                } else if [atoms.PNG, atoms.BMP, atoms.X_BMP, atoms.MS_BMP].contains(&target) {
                    let bytes = if target == atoms.PNG {
                        if png.is_none() {
                            let mut bytes = Vec::new();
                            image
                                .as_ref()
                                .expect("uncompressed clipboard")
                                .write_png(&mut bytes)?;
                            png = Some(bytes);
                        }
                        png.as_deref().unwrap()
                    } else {
                        if bmp.is_none() {
                            let decoded;
                            let source = if let Some(image) = image.as_ref() {
                                image
                            } else {
                                decoded = decode_clipboard_png(
                                    png.as_deref().expect("compressed clipboard"),
                                )?;
                                &decoded
                            };
                            bmp = Some(bitmap(source));
                        }
                        bmp.as_deref().unwrap()
                    };
                    if bytes.len() > CHUNK {
                        let watched = conn
                            .change_window_attributes(
                                request.requestor,
                                &ChangeWindowAttributesAux::new().event_mask(
                                    EventMask::PROPERTY_CHANGE | EventMask::STRUCTURE_NOTIFY,
                                ),
                            )?
                            .check();
                        watched
                            .and_then(|()| {
                                conn.change_property32(
                                    PropMode::REPLACE,
                                    request.requestor,
                                    property,
                                    atoms.INCR,
                                    &[bytes.len() as u32],
                                )?
                                .check()
                            })
                            .map(|()| {
                                pending.insert((request.requestor, property), (target, 0));
                            })
                    } else {
                        conn.change_property8(
                            PropMode::REPLACE,
                            request.requestor,
                            property,
                            target,
                            bytes,
                        )?
                        .check()
                    }
                } else {
                    notify(&conn, request, NONE)?;
                    continue;
                };
                notify(&conn, request, if result.is_ok() { property } else { NONE })?;
            }
            Event::PropertyNotify(event) if event.state == Property::DELETE => {
                let key = (event.window, event.atom);
                if let Some((target, offset)) = pending.get_mut(&key) {
                    let bytes = if *target == atoms.PNG {
                        png.as_deref().unwrap()
                    } else {
                        bmp.as_deref().unwrap()
                    };
                    let end = (*offset + CHUNK).min(bytes.len());
                    let sent = conn
                        .change_property8(
                            PropMode::REPLACE,
                            event.window,
                            event.atom,
                            *target,
                            &bytes[*offset..end],
                        )?
                        .check();
                    if sent.is_err() || *offset == end {
                        pending.remove(&key);
                    } else {
                        *offset = end;
                    }
                }
            }
            _ => {}
        }
        if image.is_none() && pending.is_empty() {
            bmp = None;
        }
    }
    Ok(())
}

fn decode_clipboard_png(bytes: &[u8]) -> Result<Image> {
    let mut reader = png::Decoder::new(std::io::Cursor::new(bytes)).read_info()?;
    let mut buffer = vec![
        0;
        reader
            .output_buffer_size()
            .ok_or("Invalid clipboard PNG size.")?
    ];
    let frame = reader.next_frame(&mut buffer)?;
    let pixels = buffer[..frame.buffer_size()]
        .chunks_exact(3)
        .map(|rgb| u32::from_be_bytes([0, rgb[0], rgb[1], rgb[2]]))
        .collect();
    Ok(Image {
        width: frame.width as i32,
        height: frame.height as i32,
        pixels,
    })
}

fn notify(conn: &impl Connection, request: SelectionRequestEvent, property: Atom) -> Result<()> {
    let event = SelectionNotifyEvent {
        response_type: SELECTION_NOTIFY_EVENT,
        sequence: 0,
        time: request.time,
        requestor: request.requestor,
        selection: request.selection,
        target: request.target,
        property,
    };
    let _ = conn
        .send_event(false, request.requestor, EventMask::NO_EVENT, event)?
        .check();
    Ok(())
}

fn bitmap(image: &Image) -> Vec<u8> {
    let row_bytes = image.width as usize * 3;
    let stride = (row_bytes + 3) & !3;
    let length = (stride * image.height as usize) as u32;
    let mut bmp = Vec::with_capacity(length as usize + 54);
    bmp.extend_from_slice(b"BM");
    for field in [length + 54, 0, 54, 40] {
        bmp.extend_from_slice(&field.to_le_bytes());
    }
    bmp.extend_from_slice(&image.width.to_le_bytes());
    bmp.extend_from_slice(&image.height.to_le_bytes());
    bmp.extend_from_slice(&1u16.to_le_bytes());
    bmp.extend_from_slice(&24u16.to_le_bytes());
    for field in [0, length, 0, 0, 0, 0] {
        bmp.extend_from_slice(&field.to_le_bytes());
    }
    for row in image.pixels.rchunks_exact(image.width as usize) {
        for &pixel in row {
            bmp.extend_from_slice(&pixel.to_le_bytes()[..3]);
        }
        bmp.extend_from_slice(&[0; 3][..stride - row_bytes]);
    }
    bmp
}
