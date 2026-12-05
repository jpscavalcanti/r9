#![allow(unused_variables, dead_code)]

pub unsafe fn outb(port: u16, b: u8) {
    #[cfg(not(test))]
    unsafe {
        core::arch::asm!("outb %al, %dx", in("dx") port, in("al") b, options(att_syntax));
    }
}

pub unsafe fn inb(port: u16) -> u8 {
    #[cfg(not(test))]
    unsafe {
        let b: u8;
        core::arch::asm!("inb %dx, %al", in("dx") port, out("al") b, options(att_syntax));
        b
    }
    #[cfg(test)]
    0
}

pub unsafe fn outw(port: u16, w: u16) {
    #[cfg(not(test))]
    unsafe {
        core::arch::asm!("outw %ax, %dx", in("dx") port, in("ax") w, options(att_syntax));
    }
}

pub unsafe fn outl(port: u16, l: u32) {
    #[cfg(not(test))]
    unsafe {
        core::arch::asm!("outl %eax, %dx", in("dx") port, in("ax") l, options(att_syntax));
    }
}
