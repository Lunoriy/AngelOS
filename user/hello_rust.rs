#![no_std]
#![no_main]

use core::arch::asm;
use core::panic::PanicInfo;

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    loop {
        core::hint::spin_loop();
    }
}

unsafe fn syscall3(number: u64, a: u64, b: u64, c: u64) -> i64 {
    let result: i64;
    asm!(
        "syscall",
        inlateout("rax") number => result,
        in("rdi") a,
        in("rsi") b,
        in("rdx") c,
        lateout("rcx") _,
        lateout("r11") _,
        options(nostack)
    );
    result
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    static MESSAGE: &[u8] = b"Hello from Rust on AngelOS! (no_std)\n";
    unsafe {
        let _ = syscall3(0, 1, MESSAGE.as_ptr() as u64, MESSAGE.len() as u64);
        let _ = syscall3(2, 0, 0, 0);
    }
    loop {
        core::hint::spin_loop();
    }
}
