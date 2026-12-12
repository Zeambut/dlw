use crate::model::WallpaperItem;
use crate::storage;
use std::ffi::OsStr;
use std::fs;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use windows::core::PCWSTR;
use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, DeleteDC, DeleteObject, GetDIBits, GetObjectW, BITMAP, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP,
};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::UI::Shell::{
    IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_BIGGERSIZEOK, SIIGBF_THUMBNAILONLY,
};

pub fn thumbnails_dir() -> PathBuf {
    let dir = storage::app_data_dir().join("thumbnails");
    let _ = fs::create_dir_all(&dir);
    dir
}

pub fn resolve_thumbnail(item: &WallpaperItem) -> Option<PathBuf> {
    if let Some(custom) = &item.thumbnail {
        let p = PathBuf::from(custom);
        if p.is_file() {
            return Some(p);
        }
    }

    if crate::model::WallpaperKind::is_supported_image(Path::new(&item.source)) {
        let src = PathBuf::from(&item.source);
        if src.is_file() {
            return Some(src);
        }
    }

    let bmp = thumbnails_dir().join(format!("{}.bmp", item.id));
    if bmp.is_file() {
        return Some(bmp);
    }

    let jpg = thumbnails_dir().join(format!("{}.jpg", item.id));
    if jpg.is_file() {
        return Some(jpg);
    }

    None
}

pub fn export_still_frame_png(item: &WallpaperItem) -> anyhow::Result<PathBuf> {
    let exports_dir = storage::app_data_dir().join("exports");
    let _ = fs::create_dir_all(&exports_dir);
    let out_png = exports_dir.join(format!("{}_still.png", item.id));
    let src_path = Path::new(&item.source);

    if crate::model::WallpaperKind::is_supported_image(src_path) && src_path.is_file() {
        let img = image::open(src_path)?;
        img.save(&out_png)?;
        return Ok(out_png);
    }

    if src_path.is_file() {
        let tmp_bmp = exports_dir.join(format!("{}_still.bmp", item.id));
        if extract_windows_shell_thumbnail(&item.source, &tmp_bmp, 1920, 1080).is_ok() {
            if let Ok(img) = image::open(&tmp_bmp) {
                let _ = img.save(&out_png);
                let _ = fs::remove_file(&tmp_bmp);
                if out_png.is_file() {
                    return Ok(out_png);
                }
            }
            return Ok(tmp_bmp);
        }
    }

    if let Some(thumb) = resolve_thumbnail(item) {
        if let Ok(img) = image::open(&thumb) {
            img.save(&out_png)?;
            return Ok(out_png);
        }
        return Ok(thumb);
    }

    Err(anyhow::anyhow!(
        "Could not extract still frame from {}",
        item.title
    ))
}

pub fn ensure_thumbnail_async(item: WallpaperItem) {
    if resolve_thumbnail(&item).is_some() {
        return;
    }

    std::thread::Builder::new()
        .name("dlw-thumb-gen".into())
        .spawn(move || {
            if Path::new(&item.source).is_file() {
                let bmp_out = thumbnails_dir().join(format!("{}.bmp", item.id));
                if extract_windows_shell_thumbnail(&item.source, &bmp_out, 480, 270).is_ok() {
                    return;
                }

                // Fallback to ffmpeg if installed in PATH
                let jpg_out = thumbnails_dir().join(format!("{}.jpg", item.id));
                const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                let _ = Command::new("ffmpeg")
                    .creation_flags(CREATE_NO_WINDOW)
                    .args([
                        "-y",
                        "-ss",
                        "00:00:01",
                        "-i",
                        &item.source,
                        "-frames:v",
                        "1",
                        "-vf",
                        "scale=480:-1",
                        jpg_out.to_str().unwrap_or(""),
                    ])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
        })
        .ok();
}

fn extract_windows_shell_thumbnail(
    source_path: &str,
    out_bmp_path: &Path,
    target_w: i32,
    target_h: i32,
) -> anyhow::Result<()> {
    let abs = fs::canonicalize(source_path).unwrap_or_else(|_| PathBuf::from(source_path));
    let clean_str = abs
        .to_string_lossy()
        .trim_start_matches(r"\\?\")
        .to_string();

    let wide: Vec<u16> = OsStr::new(&clean_str)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    unsafe {
        let com_ok = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
        let res = (|| -> anyhow::Result<()> {
            let factory: IShellItemImageFactory =
                SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None)?;

            let size = SIZE {
                cx: target_w,
                cy: target_h,
            };
            let hbitmap: HBITMAP = factory
                .GetImage(size, SIIGBF_THUMBNAILONLY | SIIGBF_BIGGERSIZEOK)
                .or_else(|_| factory.GetImage(size, SIIGBF_BIGGERSIZEOK))?;

            let save_res = save_hbitmap_as_bmp(hbitmap, out_bmp_path);
            let _ = DeleteObject(hbitmap.into());
            save_res
        })();

        if com_ok {
            CoUninitialize();
        }
        res
    }
}

unsafe fn save_hbitmap_as_bmp(hbitmap: HBITMAP, out_path: &Path) -> anyhow::Result<()> {
    let mut bm = BITMAP::default();
    let got = unsafe {
        GetObjectW(
            hbitmap.into(),
            std::mem::size_of::<BITMAP>() as i32,
            Some(&mut bm as *mut _ as *mut std::ffi::c_void),
        )
    };
    if got == 0 || bm.bmWidth <= 0 || bm.bmHeight <= 0 {
        anyhow::bail!("Invalid HBITMAP dimensions");
    }

    let w = bm.bmWidth as u32;
    let h = bm.bmHeight.unsigned_abs();
    let stride = ((w * 3 + 3) & !3) as usize;
    let img_size = (stride * h as usize) as u32;

    let mut bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w as i32,
            biHeight: h as i32,
            biPlanes: 1,
            biBitCount: 24,
            biCompression: BI_RGB.0,
            biSizeImage: img_size,
            ..Default::default()
        },
        ..Default::default()
    };

    let mut pixels = vec![0u8; img_size as usize];
    let hdc = unsafe { CreateCompatibleDC(None) };
    let scanlines = unsafe {
        GetDIBits(
            hdc,
            hbitmap,
            0,
            h,
            Some(pixels.as_mut_ptr() as *mut std::ffi::c_void),
            &mut bmi,
            DIB_RGB_COLORS,
        )
    };
    let _ = unsafe { DeleteDC(hdc) };

    if scanlines == 0 {
        anyhow::bail!("GetDIBits returned 0 scanlines");
    }

    let file_size = 54 + img_size;
    let mut buf = Vec::with_capacity(file_size as usize);
    buf.extend_from_slice(b"BM");
    buf.extend_from_slice(&file_size.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes());
    buf.extend_from_slice(&54u32.to_le_bytes());
    buf.extend_from_slice(&40u32.to_le_bytes());
    buf.extend_from_slice(&(w as i32).to_le_bytes());
    buf.extend_from_slice(&(h as i32).to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes());
    buf.extend_from_slice(&24u16.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes());
    buf.extend_from_slice(&img_size.to_le_bytes());
    buf.extend_from_slice(&2835u32.to_le_bytes());
    buf.extend_from_slice(&2835u32.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes());
    buf.extend_from_slice(&pixels);

    fs::write(out_path, buf)?;
    Ok(())
}
