//! The PC's 16550 UARTs.

use crate::pio::{inb, outb};

// Registers, as offsets from the UART's base port.
const RBR: u16 = 0; // Receive buffer (read), with DLAB clear
const THR: u16 = 0; // Transmit holding (write), with DLAB clear
const DLL: u16 = 0; // Divisor latch, low byte, with DLAB set
const IER: u16 = 1; // Interrupt enable, with DLAB clear
const DLM: u16 = 1; // Divisor latch, high byte, with DLAB set
const FCR: u16 = 2; // FIFO control (write)
const LCR: u16 = 3; // Line control
const MCR: u16 = 4; // Modem control
const LSR: u16 = 5; // Line status

const IER_RDA: u8 = 1 << 0; // Received data available
const FCR_ENABLE: u8 = 1 << 0;
const FCR_CLEAR_RX: u8 = 1 << 1;
const FCR_CLEAR_TX: u8 = 1 << 2;
const FCR_TRIGGER_1: u8 = 0 << 6; // Interrupt on each byte
const LCR_8N1: u8 = 0b11;
const LCR_DLAB: u8 = 1 << 7;
const MCR_DTR: u8 = 1 << 0;
const MCR_RTS: u8 = 1 << 1;
const MCR_OUT2: u8 = 1 << 3; // Gates the IRQ line, on a PC
const LSR_DR: u8 = 1 << 0; // Data ready
const LSR_THRE: u8 = 1 << 5; // Transmit holding register empty

/// The 115200 Hz clock's divisor for 115200 baud.
const DIVISOR: u16 = 1;

/// The receive FIFO's size.
pub const RX_FIFO: usize = 16;

/// COM1's ISA IRQ.
pub const COM1_IRQ: u8 = 4;

pub struct Uart16550 {
    port: u16,
}

impl Uart16550 {
    /// COM1.  These constants are the only Uart16550s, so `port` is always a
    /// 16550's.
    pub const COM1: Uart16550 = Uart16550 { port: 0x3f8 };

    fn read(&self, reg: u16) -> u8 {
        // SAFETY: the port is a 16550's (see COM1).
        unsafe { inb(self.port + reg) }
    }

    fn write(&self, reg: u16, b: u8) {
        // SAFETY: as in read.
        unsafe { outb(self.port + reg, b) }
    }

    /// 115200 8N1, FIFOs on, interrupts off.
    pub fn init(&self) {
        self.write(IER, 0);
        self.write(LCR, LCR_DLAB);
        self.write(DLL, DIVISOR as u8);
        self.write(DLM, (DIVISOR >> 8) as u8);
        self.write(LCR, LCR_8N1);
        self.write(FCR, FCR_ENABLE | FCR_CLEAR_RX | FCR_CLEAR_TX | FCR_TRIGGER_1);
        self.write(MCR, MCR_DTR | MCR_RTS | MCR_OUT2);
    }

    /// Interrupt on each received byte.
    pub fn enable_receive_interrupt(&self) {
        self.write(IER, IER_RDA);
    }

    /// Read received bytes into `buf` until it's full or the FIFO is empty,
    /// and return how many.  An empty FIFO quietens the interrupt.
    pub fn drain(&self, buf: &mut [u8]) -> usize {
        let mut n = 0;
        while n < buf.len() && self.read(LSR) & LSR_DR != 0 {
            buf[n] = self.read(RBR);
            n += 1;
        }
        n
    }
}

impl port::console::Uart for Uart16550 {
    /// Wait for the transmitter, then send `b`.
    fn putb(&self, b: u8) {
        while self.read(LSR) & LSR_THRE == 0 {
            core::hint::spin_loop();
        }
        self.write(THR, b);
    }
}
