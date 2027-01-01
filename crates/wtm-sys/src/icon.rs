//! Small icons of executables and Store apps, as RGBA pixels.

use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DeleteObject, GetDC, GetDIBits,
    GetObjectW, HBITMAP, HGDIOBJ, ReleaseDC,
};
use windows::Win32::System::ApplicationInstallationAndServicing::{
    INSTALLPROPERTY_PRODUCTICON, MsiGetProductInfoW,
};
use windows::Win32::UI::Shell::{
    ExtractIconExW, IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_ICONONLY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DestroyIcon, GetIconInfo, GetSystemMetrics, HICON, ICONINFO, SM_CXSMICON,
};
use windows::core::{PCWSTR, PWSTR};

/// An icon image: `size` x `size` RGBA pixels, not premultiplied. Small
/// icons are 16 px at 100 % display scale and larger on scaled displays.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IconImage {
    pub size: u32,
    pub rgba: Vec<u8>,
}

/// The small icon of the executable at `path` (16 px at 100 % display scale,
/// 20 or 24 px at 125 or 150 % in a DPI-aware process); `None` when the file
/// has no icon or cannot be read.
pub fn small_icon(path: &str) -> Option<IconImage> {
    small_icon_at(path, 0)
}

/// [`small_icon`] for the icon at `index` in the file, counted from 0; a
/// negative index is an icon's resource number instead, as in a shortcut.
pub fn small_icon_at(path: &str, index: i32) -> Option<IconImage> {
    let wide: Vec<u16> = path.encode_utf16().chain([0]).collect();
    let mut icon = HICON::default();
    // SAFETY: `wide` is NUL-terminated; one small icon is written to `icon`.
    let count = unsafe { ExtractIconExW(PCWSTR(wide.as_ptr()), index, None, Some(&mut icon), 1) };
    if count == 0 || icon.is_invalid() {
        return None;
    }
    let image = pixels(icon);
    // SAFETY: the icon was created for us by ExtractIconExW.
    unsafe {
        let _ = DestroyIcon(icon);
    }
    image
}

/// The small icon of a Store app by its Application User Model ID
/// (`<package family>!<application>`), as Windows shows it in Start: the
/// program an app starts is often only a helper without an icon. `None` when
/// Windows does not know the app or has no logo for it. The first time takes
/// up to some tenths of a second.
pub fn store_icon(app_id: &str) -> Option<IconImage> {
    // Anything less names the folder of all apps, which has an icon too.
    let (family, application) = app_id.split_once('!')?;
    if family.is_empty() || application.is_empty() {
        return None;
    }
    let _com = crate::com::ComScope::enter();
    let name: Vec<u16> = format!(r"shell:AppsFolder\{app_id}")
        .encode_utf16()
        .chain([0])
        .collect();
    // SAFETY: `name` is NUL-terminated and outlives the call.
    let item: IShellItemImageFactory =
        unsafe { SHCreateItemFromParsingName(PCWSTR(name.as_ptr()), None) }.ok()?;
    // SAFETY: takes no pointers.
    let px = unsafe { GetSystemMetrics(SM_CXSMICON) }.max(16);
    // Without ICONONLY the logo comes smaller, on an empty plate.
    // SAFETY: `item` is a live interface; the bitmap is ours, deleted below.
    let bitmap = unsafe { item.GetImage(SIZE { cx: px, cy: px }, SIIGBF_ICONONLY) }.ok()?;
    let image = read_bitmaps(bitmap, HBITMAP::default());
    // SAFETY: the bitmap was created for us by GetImage.
    unsafe {
        let _ = DeleteObject(HGDIOBJ(bitmap.0));
    }
    // Packages without a logo of their own often hold a plain square.
    image.filter(|image| !one_colour(image))
}

fn one_colour(image: &IconImage) -> bool {
    let pixels = image.rgba.as_chunks::<4>().0;
    pixels.iter().all(|pixel| *pixel == pixels[0])
}

/// The file in which Windows Installer keeps the icon of the product with the
/// code `product` (`{...}`). `None` when it has none or is not installed.
pub fn installer_icon(product: &str) -> Option<String> {
    let product: Vec<u16> = product.encode_utf16().chain([0]).collect();
    let mut path = [0u16; 1024];
    let mut len = path.len() as u32;
    // SAFETY: `product` ends in NUL; `path` is writable for `len` characters.
    let status = unsafe {
        MsiGetProductInfoW(
            PCWSTR(product.as_ptr()),
            INSTALLPROPERTY_PRODUCTICON,
            Some(PWSTR(path.as_mut_ptr())),
            Some(&mut len),
        )
    };
    let path = path.get(..len as usize)?;
    (status == 0 && !path.is_empty()).then(|| crate::utf16_lossy(path))
}

/// Reads the colour (and, for icons without alpha, the mask) bitmap.
fn pixels(icon: HICON) -> Option<IconImage> {
    let mut info = ICONINFO::default();
    // SAFETY: `icon` is valid; GetIconInfo creates two bitmaps we delete below.
    unsafe { GetIconInfo(icon, &mut info).ok()? };
    let result = read_bitmaps(info.hbmColor, info.hbmMask);
    // SAFETY: both bitmaps belong to us now.
    unsafe {
        let _ = DeleteObject(HGDIOBJ(info.hbmColor.0));
        let _ = DeleteObject(HGDIOBJ(info.hbmMask.0));
    }
    result
}

fn read_bitmaps(color: HBITMAP, mask: HBITMAP) -> Option<IconImage> {
    if color.is_invalid() {
        return None;
    }
    // Read at the bitmap's own size: GetDIBits converts the pixel format but
    // does not scale, so a fixed 16 px would crop larger icons to a corner.
    let mut bitmap = BITMAP::default();
    // SAFETY: `color` is a valid bitmap; `bitmap` is a writable BITMAP.
    let got = unsafe {
        GetObjectW(
            HGDIOBJ(color.0),
            size_of::<BITMAP>() as i32,
            Some((&raw mut bitmap).cast()),
        )
    };
    if got == 0 || bitmap.bmWidth != bitmap.bmHeight || !(1..=256).contains(&bitmap.bmWidth) {
        return None;
    }
    let size = bitmap.bmWidth as u32;
    let read = |bitmap: HBITMAP| -> Option<Vec<u8>> {
        let mut header = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: size as i32,
                biHeight: -(size as i32), // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut buf = vec![0u8; (size * size * 4) as usize];
        // SAFETY: a screen DC for the conversion, released below; `buf`
        // holds `size` rows of 32-bit pixels as described by `header`.
        unsafe {
            let dc = GetDC(None);
            let lines = GetDIBits(
                dc,
                bitmap,
                0,
                size,
                Some(buf.as_mut_ptr().cast()),
                &mut header,
                DIB_RGB_COLORS,
            );
            ReleaseDC(None, dc);
            (lines == size as i32).then_some(buf)
        }
    };
    let mut bgra = read(color)?;
    // Old icons have no alpha channel: take transparency from the mask.
    if bgra.as_chunks::<4>().0.iter().all(|p| p[3] == 0) {
        let mask = read(mask)?;
        for (p, m) in bgra
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(mask.as_chunks::<4>().0)
        {
            p[3] = if m[0] == 0 { 255 } else { 0 };
        }
    }
    for p in bgra.as_chunks_mut::<4>().0 {
        p.swap(0, 2);
    }
    Some(IconImage { size, rgba: bgra })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_icon_of_a_system_program() {
        let icon = small_icon(r"C:\Windows\System32\notepad.exe").expect("notepad has an icon");
        assert_eq!(icon.size, 16);
        assert_eq!(icon.rgba.len(), 16 * 16 * 4);
        assert!(
            icon.rgba.as_chunks::<4>().0.iter().any(|p| p[3] > 0),
            "not fully transparent"
        );
    }

    #[test]
    fn a_plain_square_is_no_logo() {
        let image = |rgba: &[u8]| IconImage {
            size: 2,
            rgba: rgba.to_vec(),
        };
        assert!(one_colour(&image(&[0, 0, 0, 255].repeat(4))));
        let mut dot = [0, 0, 0, 255].repeat(4);
        dot[4] = 90;
        assert!(!one_colour(&image(&dot)));
    }

    #[test]
    fn a_product_that_is_not_installed_has_no_icon() {
        for product in ["{00000000-0000-0000-0000-000000000000}", "not a code", ""] {
            assert_eq!(installer_icon(product), None, "{product}");
        }
    }

    #[test]
    fn icons_larger_than_16_px_are_read_whole() {
        use windows::Win32::Graphics::Gdi::CreateBitmap;
        use windows::Win32::UI::WindowsAndMessaging::CreateIconIndirect;
        // A 24 px icon (a small icon at 150 % scale): opaque red, with the
        // bottom-right pixel blue, which a 16 px read would never reach.
        let size = 24usize;
        let mut bgra = [0u8, 0, 255, 255].repeat(size * size);
        let last = bgra.len() - 4;
        bgra[last..].copy_from_slice(&[255, 0, 0, 255]);
        let mask = vec![0u8; size * size / 8];
        // SAFETY: the buffers hold `size` rows of 32 and 1 bits per pixel;
        // the bitmaps and the icon are freed below.
        unsafe {
            let color = CreateBitmap(size as i32, size as i32, 1, 32, Some(bgra.as_ptr().cast()));
            let mask = CreateBitmap(size as i32, size as i32, 1, 1, Some(mask.as_ptr().cast()));
            let icon = CreateIconIndirect(&ICONINFO {
                fIcon: true.into(),
                hbmColor: color,
                hbmMask: mask,
                ..Default::default()
            })
            .unwrap();
            let image = pixels(icon).expect("pixels");
            let _ = DestroyIcon(icon);
            let _ = DeleteObject(HGDIOBJ(color.0));
            let _ = DeleteObject(HGDIOBJ(mask.0));
            assert_eq!(image.size, 24);
            assert_eq!(image.rgba.len(), size * size * 4);
            assert_eq!(image.rgba[..4], [255, 0, 0, 255], "red, as RGBA");
            assert_eq!(image.rgba[last..], [0, 0, 255, 255], "the far corner");
        }
    }

    #[test]
    fn unknown_store_apps_have_no_icon() {
        for id in ["", "!", "RustWTM.Test_0123456789abc!App", "not an app"] {
            assert!(store_icon(id).is_none(), "{id}");
        }
    }

    #[test]
    fn missing_files_and_iconless_files_have_none() {
        assert!(small_icon(r"C:\definitely\missing.exe").is_none());
        assert!(small_icon(r"C:\Windows\System32\drivers\etc\hosts").is_none());
        let library = r"C:\Windows\System32\shell32.dll";
        assert!(small_icon_at(library, 3).is_some());
        assert_ne!(small_icon_at(library, 3), small_icon(library));
        assert!(small_icon_at(library, 1_000_000).is_none());
    }
}
