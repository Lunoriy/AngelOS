//! ANGEL COM — the kernel's serial console (COM1, 115200 8N1).
//!
//! The console is brought up before anything else and is the primary ANGEL
//! TERMINAL transport in stage 1: it needs no firmware service, so it keeps
//! working after `ExitBootServices`, when the kernel owns the machine.

use core::fmt;

pub const COM1: u16 = 0x3F8;
const SCRATCH: u16 = 7;

static mut PORT: u16 = COM1;
static mut PRESENT: bool = false;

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

/// Read one 16-bit word.
///
/// # Safety
/// CPL0 only; the caller must know the port is safe to read.
#[inline]
pub unsafe fn inw(port: u16) -> u16 {
    let value: u16;
    core::arch::asm!("in ax, dx", out("ax") value, in("dx") port, options(nostack, preserves_flags));
    value
}

/// Read one 32-bit dword.
///
/// # Safety
/// CPL0 only; the caller must know the port is safe to read.
#[inline]
pub unsafe fn inl(port: u16) -> u32 {
    let value: u32;
    core::arch::asm!("in eax, dx", out("eax") value, in("dx") port, options(nostack, preserves_flags));
    value
}

/// Write one 16-bit word.
///
/// # Safety
/// CPL0 only; the caller must know the port is safe to write.
#[inline]
pub unsafe fn outw(port: u16, value: u16) {
    core::arch::asm!("out dx, ax", in("dx") port, in("ax") value, options(nostack, preserves_flags));
}

/// Write one 32-bit dword.
///
/// # Safety
/// CPL0 only; the caller must know the port is safe to write.
#[inline]
pub unsafe fn outl(port: u16, value: u32) {
    core::arch::asm!("out dx, eax", in("dx") port, in("eax") value, options(nostack, preserves_flags));
}

/// Probe for a 16550-compatible UART with the scratch register (offset 7).
/// Firmware may leave any value there, so two complementary patterns are used.
pub fn detect(port: u16) -> bool {
    unsafe {
        outb(port + SCRATCH, 0x5A);
        if inb(port + SCRATCH) != 0x5A {
            return false;
        }
        outb(port + SCRATCH, 0xA5);
        inb(port + SCRATCH) == 0xA5
    }
}

/// Program the first serial port as the diagnostic console: no interrupts,
/// 115200 baud, 8 data bits, no parity, 1 stop bit, FIFO enabled, DTR+RTS
/// raised. A missing UART is recorded, not treated as fatal: the screen remains
/// a usable sink and every later write skips the dead port.
pub fn init() {
    init_port(COM1);
}

/// Program an explicit UART base. Used by `init`; a different base helps on
/// boards that boot their debug console on COM2.
pub fn init_port(base: u16) {
    let present = detect(base);
    unsafe {
        PORT = base;
        PRESENT = present;
        outb(base + 1, 0x00); // disable UART interrupts
        outb(base + 3, 0x80); // divisor latch access
        outb(base + 0, 0x01); // 1 -> 115200 baud
        outb(base + 1, 0x00);
        outb(base + 3, 0x03); // 8N1
        outb(base + 2, 0xC7); // FIFO: enable, clear, 14-byte threshold
        outb(base + 4, 0x03); // DTR | RTS
        outb(base + 7, 0x00); // leave the scratch register clean
    }
}

/// True when the scratch-register probe found a UART at the configured base.
pub fn present() -> bool {
    unsafe { PRESENT }
}

/// Configured UART base port.
pub fn port() -> u16 {
    unsafe { PORT }
}

/// Block until the transmitter is empty, then send one raw byte. Every byte is
/// mirrored to the GOP boot console as well; the UART remains the diagnostic
/// transport and the framebuffer is the local display.
pub fn write_byte(byte: u8) {
    emit_byte(byte, true, true);
}

/// Send one byte to the selected sinks. A dead UART is skipped so a machine
/// without COM1 still boots with the screen log only.
pub fn emit_byte(byte: u8, uart: bool, screen: bool) {
    if screen {
        // The terminal window owns the screen once it exists: the byte lands in
        // a surface cell and nothing is written to the GOP buffer. Only when
        // there is no window does the direct console run.
        if !crate::terminal::platform::console_byte(byte) {
            crate::splash::console_byte(byte);
        }
    }
    if !uart || unsafe { !PRESENT } {
        return;
    }
    let port = unsafe { PORT };
    unsafe {
        // Bounded wait: a missing UART must not hang the kernel.
        for _ in 0..1_000_000 {
            if inb(port + 5) & 0x20 != 0 {
                break;
            }
            core::hint::spin_loop();
        }
        outb(port, byte);
    }
}

/// Send a string to the selected sinks, translating `\n` into CRLF.
pub fn emit(text: &str, uart: bool, screen: bool) {
    // Every console line also reaches the boot log ring. Buffering does no I/O,
    // so a fault handler may log here; the disk write waits for a flush.
    crate::log::capture(text);
    if text.contains("[fatal]") { crate::splash::panic_takeover(); }
    for byte in text.bytes() {
        if byte == b'\n' {
            emit_byte(b'\r', uart, screen);
        }
        emit_byte(byte, uart, screen);
        if byte == b'\n' { crate::splash::orbital_tick(); }
    }
}

/// Write a string to the console without adding it to the boot-log ring.
///
/// A full-screen program repaints its whole screen on every key, and those
/// frames are not log lines. They go to the UART and the terminal window only,
/// so `/var/log/boot.log` keeps the boot and the shell commands. The caller
/// sends its own `\r\n` and flushes the window when the frame is complete.
pub fn emit_raw(text: &str) {
    for byte in text.bytes() {
        emit_byte(byte, true, true);
    }
}

/// Non-blocking read of one byte from the UART receive buffer.
pub fn try_read() -> Option<u8> {
    unsafe {
        if !PRESENT {
            return None;
        }
        let port = PORT;
        if inb(port + 5) & 0x01 != 0 {
            Some(inb(port))
        } else {
            None
        }
    }
}

/// True when at least one received byte waits in the UART.
pub fn ready() -> bool {
    unsafe {
        PRESENT && (inb(PORT + 5) & 0x01 != 0)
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
        emit(text, true, true);
        Ok(())
    }
}

/// Render one formatted argument list on the console.
pub fn print_fmt(args: fmt::Arguments) {
    let mut writer = SerialWriter;
    let _ = fmt::Write::write_fmt(&mut writer, args);
    // One formatted write is one batch of output: compose and present the
    // damaged rectangle now, so scrolling and typing reach the window at once.
    // Before the terminal exists this is a no-op.
    let _ = crate::terminal::platform::flush();
}
