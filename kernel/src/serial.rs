//! ANGEL COM — the kernel's serial console (COM1, 115200 8N1).
//!
//! The console is brought up before anything else and is the primary ANGEL
//! TERMINAL transport in stage 1: it needs no firmware service, so it keeps
//! working after `ExitBootServices`, when the kernel owns the machine.

use core::fmt;

const COM1: u16 = 0x3F8;

/// Write one byte to an I/O port.
///
/// # Safety
/// CPL0 only; the caller must know the port is safe to write.
#[inline]
pub unsafe fn outb(port: u16, value: u8) {
    core::arch::asm!("out dx, al", in("dx") port, in("al") value, options(nostack, preserves_flags));
}

/// Read one byte from an I/O port.
///
/// # Safety
/// CPL0 only; the caller must know the port is safe to read.
#[inline]
pub unsafe fn inb(port: u16) -> u8 {
    let value: u8;
    core::arch::asm!("in al, dx", out("al") value, in("dx") port, options(nostack, preserves_flags));
    value
}

/// Program COM1: no interrupts, 115200 baud, 8 data bits, no parity, 1 stop bit,
/// FIFO enabled, DTR+RTS raised.
pub fn init() {
    unsafe {
        outb(COM1 + 1, 0x00); // disable UART interrupts
        outb(COM1 + 3, 0x80); // divisor latch access
        outb(COM1 + 0, 0x01); // 1 -> 115200 baud
        outb(COM1 + 1, 0x00);
        outb(COM1 + 3, 0x03); // 8N1
        outb(COM1 + 2, 0xC7); // FIFO: enable, clear, 14-byte threshold
        outb(COM1 + 4, 0x03); // DTR | RTS
    }
}

/// Block until the transmitter is empty, then send one raw byte. Every byte is
/// mirrored to the GOP boot console as well; the UART remains the diagnostic
/// transport and the framebuffer is the local display.
pub fn write_byte(byte: u8) {
    crate::splash::console_byte(byte);
    unsafe {
        // Bounded wait: a missing UART must not hang the kernel.
        for _ in 0..1_000_000 {
            if inb(COM1 + 5) & 0x20 != 0 {
                break;
            }
            core::hint::spin_loop();
        }
        outb(COM1, byte);
    }
}

/// Non-blocking read of one byte from the UART receive buffer.
pub fn try_read() -> Option<u8> {
    unsafe {
        if inb(COM1 + 5) & 0x01 != 0 {
            Some(inb(COM1))
        } else {
            None
        }
    }
}

/// Blocking read: parks the CPU in `hlt` between polls so the kernel idles at
/// effectively zero load instead of spinning on the UART.
pub fn read_byte() -> u8 {
    loop {
        if let Some(byte) = try_read() {
            return byte;
        }
        crate::interrupts::idle();
    }
}

/// Write a string, translating `\n` into CRLF for terminals.
pub fn write_str(text: &str) {
    print_fmt(format_args!("{}", text));
}

/// `core::fmt` sink for the console.
pub struct SerialWriter;

impl fmt::Write for SerialWriter {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        for byte in text.bytes() {
            if byte == b'\n' {
                write_byte(b'\r');
            }
            write_byte(byte);
        }
        Ok(())
    }
}

/// Render one formatted argument list on the console.
pub fn print_fmt(args: fmt::Arguments) {
    let mut writer = SerialWriter;
    let _ = fmt::Write::write_fmt(&mut writer, args);
}
