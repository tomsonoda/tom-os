// SPDX-License-Identifier: GPL-2.0-only
//! virtio's entropy device: random bytes from the machine that runs a
//! virtual machine (QEMU's `-device virtio-rng-pci` or `virtio-rng-device`).

use alloc::boxed::Box;
use alloc::vec::Vec;

use crate::rt::KCell;
use crate::virtio::{self, DEVICE_WRITES, Kind, Queue, Transport};

const BYTES: usize = 64;

struct Rng {
    dev: Box<dyn Transport>,
    queue: Queue,
}

/// None: not looked for yet; Some(None): there is none.
static RNG: KCell<Option<Option<Rng>>> = KCell::new(None);

fn start() -> Option<Rng> {
    let mut dev = virtio::find(Kind::Rng).into_iter().next()?;
    dev.set_status(0);
    dev.set_status(1);
    dev.set_status(1 | 2);
    dev.set_driver_features(0);
    let queue = Queue::new(dev.as_mut(), 0, 1, BYTES)?;
    dev.set_status(1 | 2 | 4);
    Some(Rng { dev, queue })
}

/// Up to 64 random bytes from the device; empty if there is none or it
/// does not answer.
pub fn read() -> Vec<u8> {
    RNG.with(|slot| {
        let Some(rng) = slot.get_or_insert_with(start) else { return Vec::new() };
        rng.queue.set_desc(0, BYTES as u32, DEVICE_WRITES);
        rng.queue.push_avail(0);
        rng.queue.notify(rng.dev.as_mut());
        for _ in 0..50_000_000u32 {
            if let Some((_, len)) = rng.queue.pop_used() {
                let len = (len as usize).min(BYTES);
                return rng.queue.buf(0)[..len].to_vec();
            }
            core::hint::spin_loop();
        }
        Vec::new()
    })
}
