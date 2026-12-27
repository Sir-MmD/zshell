//! Printing with the dialog of Windows. The pages are pictures, which any printer takes.

use super::wide;
use crate::print::{PAPER, Paper};
use std::io::Read;
use windows_sys::Win32::Foundation::GlobalFree;
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateFontW, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDeviceCaps, HDC, LOGPIXELSX, LOGPIXELSY, PHYSICALHEIGHT, PHYSICALOFFSETX, PHYSICALOFFSETY, PHYSICALWIDTH,
    SRCCOPY, SelectObject, StretchDIBits, TextOutW,
};
use windows_sys::Win32::Storage::Xps::{AbortDoc, DOCINFOW, EndDoc, EndPage, StartDocW, StartPage};
use windows_sys::Win32::UI::Controls::Dialogs::{CommDlgExtendedError, PD_NOPAGENUMS, PD_NOSELECTION, PD_RETURNDC, PD_USEDEVMODECOPIESANDCOLLATE, PRINTDLGW, PrintDlgW};

/// Shows the print dialog and prints. False when the user cancelled.
pub async fn send(paper: Paper) -> Result<bool, String> { tokio::task::spawn_blocking(move || print(&paper)).await.map_err(|e| e.to_string())? }

fn print(paper: &Paper) -> Result<bool, String> {
    // SAFETY: a plain structure for which zero is fine. What the dialog makes is freed once, and the printer is closed below.
    let device = unsafe {
        let mut ask: PRINTDLGW = std::mem::zeroed();
        ask.lStructSize = size_of::<PRINTDLGW>() as u32;
        ask.hwndOwner = super::front();
        ask.Flags = PD_RETURNDC | PD_NOSELECTION | PD_NOPAGENUMS | PD_USEDEVMODECOPIESANDCOLLATE;
        let chosen = PrintDlgW(&mut ask) != 0;
        for memory in [ask.hDevMode, ask.hDevNames] { if !memory.is_null() { GlobalFree(memory); } }
        if !chosen {
            return match CommDlgExtendedError() { 0 => Ok(false), 0x1008 => Err("There is no printer on this computer.".into()), e => Err(format!("The print dialog did not open (error {e:#x}).")) };
        }
        ask.hDC
    };
    if device.is_null() { return Err("The printer did not answer.".into()) }
    let done = pages(device, paper);
    // SAFETY: the printer is not used after this.
    unsafe { DeleteDC(device) };
    done.map(|()| true)
}

fn pages(device: HDC, paper: &Paper) -> Result<(), String> {
    let fault = |what: &str| format!("Could not print: {what}: {}", std::io::Error::last_os_error());
    let (title, font) = (wide(&paper.title), wide("Segoe UI"));
    // SAFETY: the printer is open. All texts end with a zero, and the pictures are as large as their heads say.
    unsafe {
        let ask = |what| f64::from(GetDeviceCaps(device, what as i32));
        // Dots for each point, and how much larger or smaller than A4 this paper is.
        let (dots_x, dots_y) = (ask(LOGPIXELSX) / 72.0, ask(LOGPIXELSY) / 72.0);
        let fit = (ask(PHYSICALWIDTH) / dots_x / PAPER.0).min(ask(PHYSICALHEIGHT) / dots_y / PAPER.1);
        let (left, top) = (ask(PHYSICALOFFSETX), ask(PHYSICALOFFSETY));
        let place = |x: f64, y: f64| ((x * fit * dots_x - left) as i32, (y * fit * dots_y - top) as i32);
        let info = DOCINFOW { cbSize: size_of::<DOCINFOW>() as i32, lpszDocName: title.as_ptr(), lpszOutput: std::ptr::null(), lpszDatatype: std::ptr::null(), fwType: 0 };
        if StartDocW(device, &info) <= 0 { return Err(fault("the printer refused")) }
        let letters = CreateFontW(-((8.0 * fit * dots_y) as i32), 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 0, 0, font.as_ptr());
        let write = |x: f64, y: f64, text: &str| { let ((x, y), text) = (place(x, y), wide(text)); TextOutW(device, x, y, text.as_ptr(), text.len() as i32 - 1); };
        for (i, sheet) in paper.sheets.iter().enumerate() {
            if StartPage(device) <= 0 { AbortDoc(device); return Err(fault("a page did not start")) }
            // The settings of the printer are fresh on every page.
            let before = SelectObject(device, letters);
            write(PAPER.2, PAPER.2 - 16.0, &paper.title);
            write(PAPER.0 - PAPER.2 - 60.0, PAPER.1 - PAPER.2 + 6.0, &format!("Page {} of {}", i + 1, paper.sheets.len()));
            SelectObject(device, before);
            let mut pixels = vec![];
            flate2::read::ZlibDecoder::new(&sheet.packed[..]).read_to_end(&mut pixels).map_err(|e| e.to_string())?;
            // Windows wants blue first, and lines that end on a multiple of four bytes.
            let line = (sheet.wide * 3).next_multiple_of(4);
            let mut turned = vec![0u8; line * sheet.tall];
            for (to, from) in turned.chunks_exact_mut(line).zip(pixels.chunks_exact(sheet.wide * 3)) {
                for (to, from) in to.as_chunks_mut::<3>().0.iter_mut().zip(from.as_chunks::<3>().0) { *to = [from[2], from[1], from[0]] }
            }
            let mut head: BITMAPINFO = std::mem::zeroed();
            // A height below zero means that the first line is the topmost one.
            head.bmiHeader = BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: sheet.wide as i32, biHeight: -(sheet.tall as i32), biPlanes: 1, biBitCount: 24, biCompression: BI_RGB, ..std::mem::zeroed() };
            let (x, y) = place(PAPER.2, PAPER.2);
            let (wide, tall) = ((sheet.wide as f64 * paper.scale * fit * dots_x) as i32, (sheet.tall as f64 * paper.scale * fit * dots_y) as i32);
            StretchDIBits(device, x, y, wide, tall, 0, 0, sheet.wide as i32, sheet.tall as i32, turned.as_ptr().cast(), &head, DIB_RGB_COLORS, SRCCOPY);
            if EndPage(device) <= 0 { AbortDoc(device); return Err(fault("a page did not end")) }
        }
        DeleteObject(letters);
        if EndDoc(device) <= 0 { return Err(fault("the printer stopped")) }
    }
    Ok(())
}
