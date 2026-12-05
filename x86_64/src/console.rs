use crate::apic;
use crate::uart16550::{COM1_IRQ, RX_FIFO, Uart16550};
use port::console;

/// COM1, the console.
static COM1: Uart16550 = Uart16550::COM1;

/// Set up COM1 as the console.
pub fn init() {
    COM1.init();
    console::set_uart(&COM1);
}

/// Take COM1's input interrupt.  Needs the APIC.
pub fn start() {
    crate::trap::attach(apic::isa_vector(COM1_IRQ), interrupt);
    COM1.enable_receive_interrupt();
}

/// Drain COM1 into the console's input.  The IRQ is edge triggered, and the
/// line drops once the FIFO empties, so a byte arriving meanwhile raises a
/// new edge.
fn interrupt() {
    let mut buf = [0; RX_FIFO];
    loop {
        let n = COM1.drain(&mut buf);
        if n == 0 {
            break;
        }
        console::put_input(&buf[..n]);
    }
}
