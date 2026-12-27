//! 角色池图片只走本地二进制 IPC。请求头仅提供文件名建议，写入位置由系统对话框决定。

use std::{fs, io::Cursor};

use rfd::AsyncFileDialog;
use tauri::{
    Runtime, Window,
    ipc::{InvokeBody, Request},
};

use super::{parse_game, query::suggested_name};
use crate::error::{CommandError, CommandResult};

const MAX_BYTES: usize = 32 * 1024 * 1024;
// 同时限制解压后的内存占用。与前端画布上限一致，最多 256 MiB RGBA。
const MAX_PIXELS: u64 = 64 * 1024 * 1024;
const MAX_SIDE: u32 = 32_767;

struct Bitmap {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

fn payload(body: &InvokeBody) -> CommandResult<&[u8]> {
    match body {
        InvokeBody::Raw(bytes) => Ok(bytes),
        _ => Err(CommandError::InvalidPng),
    }
}

fn dimensions(width: u32, height: u32) -> CommandResult<()> {
    if width == 0 || height == 0 {
        return Err(CommandError::InvalidPng);
    }
    if width > MAX_SIDE || height > MAX_SIDE || u64::from(width) * u64::from(height) > MAX_PIXELS {
        return Err(CommandError::ImageTooLarge);
    }
    Ok(())
}

fn decode(bytes: &[u8]) -> CommandResult<Bitmap> {
    if bytes.len() > MAX_BYTES {
        return Err(CommandError::ImageTooLarge);
    }
    if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Err(CommandError::InvalidPng);
    }
    let invalid = |_| CommandError::InvalidPng;
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_ignore_text_chunk(true);
    decoder.set_ignore_iccp_chunk(true);
    decoder.set_transformations(png::Transformations::ALPHA | png::Transformations::STRIP_16);
    let info = decoder.read_header_info().map_err(invalid)?;
    let (width, height) = (info.width, info.height);
    dimensions(width, height)?;
    let mut reader = decoder.read_info().map_err(invalid)?;
    // Canvas 输出为静态彩色 PNG，拒绝动画及非预期像素布局。
    if reader.info().animation_control.is_some()
        || reader.output_color_type() != (png::ColorType::Rgba, png::BitDepth::Eight)
    {
        return Err(CommandError::InvalidPng);
    }
    let mut rgba = vec![0; reader.output_buffer_size().ok_or(CommandError::ImageTooLarge)?];
    reader.next_frame(&mut rgba).map_err(invalid)?;
    reader.finish().map_err(invalid)?;
    Ok(Bitmap {
        width,
        height,
        rgba,
    })
}

#[tauri::command]
pub async fn save_box_image<R: Runtime>(
    window: Window<R>,
    request: Request<'_>,
) -> CommandResult<Option<String>> {
    let header = |key: &str| request.headers().get(key)?.to_str().ok();
    let game = parse_game(header("x-game").unwrap_or_default())?;
    let name = suggested_name(header("x-default-name"), game, "png");
    let bytes = payload(request.body())?;
    // 完整验证像素与数据块，打开对话框前即释放解压缓冲。
    drop(decode(bytes)?);
    let Some(file) = AsyncFileDialog::new()
        .set_parent(&window)
        .set_file_name(name)
        .add_filter("PNG", &["png"])
        .save_file()
        .await
    else {
        return Ok(None);
    };
    // 不在用户确认覆盖后擅自修改路径。
    if !file
        .path()
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("png"))
    {
        return Err(CommandError::InvalidPngName);
    }
    fs::write(file.path(), bytes)?;
    Ok(Some(file.file_name()))
}

#[tauri::command(async)]
pub fn copy_box_image<R: Runtime>(window: Window<R>, request: Request<'_>) -> CommandResult<()> {
    let bitmap = decode(payload(request.body())?)?;
    write_clipboard(window, bitmap)
}

#[cfg(windows)]
fn write_clipboard<R: Runtime>(window: Window<R>, bitmap: Bitmap) -> CommandResult<()> {
    use std::{sync::mpsc, thread, time::Duration};
    use windows::{
        ApplicationModel::DataTransfer::{Clipboard, DataPackage},
        Graphics::Imaging::{BitmapAlphaMode, BitmapEncoder, BitmapPixelFormat},
        Storage::Streams::{InMemoryRandomAccessStream, RandomAccessStreamReference},
    };

    // 在线程池中将 RGBA 转为 Windows 位图。整个过程中不落盘。
    let encode = || -> windows::core::Result<RandomAccessStreamReference> {
        let stream = InMemoryRandomAccessStream::new()?;
        let encoder = BitmapEncoder::CreateAsync(BitmapEncoder::BmpEncoderId()?, &stream)?.join()?;
        encoder.SetPixelData(
            BitmapPixelFormat::Rgba8,
            BitmapAlphaMode::Ignore,
            bitmap.width,
            bitmap.height,
            96.0,
            96.0,
            &bitmap.rgba,
        )?;
        encoder.FlushAsync()?.join()?;
        stream.Seek(0)?;
        RandomAccessStreamReference::CreateFromStream(&stream)
    };
    let image = encode().map_err(|_| CommandError::Clipboard)?;
    drop(bitmap);

    // 主窗口线程负责提交并刷新剪贴板，确保退出后图片仍可粘贴。
    // 其它应用短暂占用剪贴板时只在工作线程等待。
    for delay in [0, 40, 100, 200] {
        thread::sleep(Duration::from_millis(delay));
        let image = image.clone();
        let (send, receive) = mpsc::sync_channel(1);
        window
            .run_on_main_thread(move || {
                let result = DataPackage::new().and_then(|package| {
                    package.SetBitmap(&image)?;
                    Clipboard::SetContent(&package)?;
                    Clipboard::Flush()
                });
                let _ = send.send(result.is_ok());
            })
            .map_err(|_| CommandError::Clipboard)?;
        if receive.recv().map_err(|_| CommandError::Clipboard)? {
            return Ok(());
        }
    }
    Err(CommandError::Clipboard)
}

#[cfg(not(windows))]
fn write_clipboard<R: Runtime>(_window: Window<R>, _bitmap: Bitmap) -> CommandResult<()> {
    Err(CommandError::Clipboard)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hoyo_box_core::models::Game;

    fn sample(color: png::ColorType, pixels: &[u8]) -> Vec<u8> {
        let mut bytes = Vec::new();
        let mut encoder = png::Encoder::new(&mut bytes, 1, 1);
        encoder.set_color(color);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(pixels).unwrap();
        writer.finish().unwrap();
        bytes
    }

    #[test]
    fn canvas_rgb_and_rgba_decode_to_rgba() {
        for (kind, pixels, alpha) in [
            (png::ColorType::Rgb, &[12, 34, 56][..], 255),
            (png::ColorType::Rgba, &[12, 34, 56, 78][..], 78),
        ] {
            let bytes = sample(kind, pixels);
            let image = decode(&bytes).unwrap();
            assert_eq!((image.width, image.height), (1, 1));
            assert_eq!(image.rgba, [12, 34, 56, alpha]);
            assert!(decode(&bytes[..bytes.len() - 12]).is_err());
        }
    }

    #[test]
    fn rejects_invalid_payloads_and_pixel_bombs() {
        for data in [b"".as_slice(), b"JPEG", b"\x89PNG\r\n\x1a\n"] {
            assert!(matches!(decode(data), Err(CommandError::InvalidPng)));
        }
        assert!(matches!(
            decode(&vec![0; MAX_BYTES + 1]),
            Err(CommandError::ImageTooLarge)
        ));
        assert!(dimensions(0, 1).is_err());
        assert!(dimensions(MAX_SIDE + 1, 1).is_err());
        assert!(dimensions(8192, 8192).is_ok());
        assert!(dimensions(8192, 8193).is_err());
    }

    #[test]
    fn png_names_are_local_and_uid_free() {
        for (input, expected) in [
            (Some(r"..\../a:/box.PNG"), "abox.png"),
            (Some("box-20261227"), "box-20261227.png"),
            (Some("box-123456789.png"), "hoyo-box-starrail.png"),
            (Some("abc.exe"), "abc.exe.png"),
            (None, "hoyo-box-starrail.png"),
        ] {
            assert_eq!(suggested_name(input, Game::StarRail, "png"), expected);
        }
    }
}
