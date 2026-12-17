#![no_std]
#![no_main]

mod document;
use core::arch::{asm, global_asm};

global_asm!(".global _start", "_start:", "call render", "ud2");

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    finish(1, &[])
}

fn finish(code: u64, data: &[u8]) -> ! {
    // Native SYS_EXIT, with the renderer's one-shot text result.
    unsafe {
        asm!("syscall","ud2",in("rax") 2u64,in("rdi") code,in("rsi") data.as_ptr(),in("rdx") data.len(),options(noreturn))
    }
}

#[no_mangle]
extern "C" fn render() -> ! {
    // A normal SYS_GETPID must be denied by the renderer syscall filter.
    let result: u64;
    unsafe { asm!("syscall",inlateout("rax") 3u64=>result,lateout("rcx") _,lateout("r11") _) }
    if result != u64::MAX {
        finish(2, &[])
    }
    let mut output = [0; 1024];
    match document::article(&mut output) {
        Some(n) => finish(0, &output[..n]),
        None => finish(1, &[]),
    }
}
