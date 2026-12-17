//! Polled virtio-gpu control queue for the primary desktop scanout.

mod protocol;

use alloc::vec::Vec;
use core::sync::atomic::{fence, Ordering};
use core::{fmt, ptr};

use crate::{cpu, interrupts, paging, pci, sync::SpinLock};

use self::protocol::{Display, DISPLAY_WORDS, HEADER_WORDS, OK, OK_DISPLAY_INFO};
use super::{Framebuffer, Rect};

const GET_DISPLAY_INFO: u32 = 0x0100;
const RESOURCE_CREATE_2D: u32 = 0x0101;
const SET_SCANOUT: u32 = 0x0103;
const RESOURCE_FLUSH: u32 = 0x0104;
const TRANSFER_TO_HOST_2D: u32 = 0x0105;
const RESOURCE_ATTACH_BACKING: u32 = 0x0106;
const FENCE: u32 = 1;

const ACKNOWLEDGE: u8 = 1;
const DRIVER: u8 = 2;
const DRIVER_OK: u8 = 4;
const FEATURES_OK: u8 = 8;
const DEVICE_NEEDS_RESET: u8 = 64;

const QUEUE_SIZE: u16 = 2;
const DESC_NEXT: u16 = 1;
const DESC_WRITE: u16 = 2;
const NO_INTERRUPT: u16 = 1;

// Two pages per window allow a capability to straddle a page boundary.
// Keep this range below PML4[1], even when PCI places a BAR above 512 GiB.
const PAGE: u64 = crate::memmap::PAGE_SIZE;
const COMMON_WINDOW: u64 = paging::IDENTITY_LIMIT - 4 * PAGE;
const NOTIFY_WINDOW: u64 = paging::IDENTITY_LIMIT - 2 * PAGE;

#[repr(C)]
struct Descriptor {
    address: u64,
    length: u32,
    flags: u16,
    next: u16,
}

#[repr(C)]
struct Available {
    flags: u16,
    index: u16,
    ring: [u16; QUEUE_SIZE as usize],
}

#[repr(C)]
struct Used {
    flags: u16,
    index: u16,
    ring: [[u32; 2]; QUEUE_SIZE as usize],
}

#[repr(C, align(16))]
struct QueueMemory {
    descriptors: [Descriptor; QUEUE_SIZE as usize],
    available: Available,
    used: Used,
    request: [u32; HEADER_WORDS + 8],
    response: [u32; DISPLAY_WORDS],
}

// The device uses identity-mapped physical addresses. Keep the ring pinned
// for the life of the kernel, including when a failed device still owns it.
static mut QUEUE: core::mem::MaybeUninit<QueueMemory> = core::mem::MaybeUninit::zeroed();

struct Transport {
    common: u64,
    notify: u64,
    avail_index: u16,
}

fn now() -> u64 {
    unsafe { core::arch::x86_64::_rdtsc() }
}

fn timeout_cycles() -> u64 {
    // The GPU probe also runs before the PIT has calibrated the TSC.
    cpu::info().tsc_hz.max(1_000_000_000) / 4
}

fn read<T: Copy>(base: u64, offset: u64) -> T {
    // SAFETY: callers use the register's natural width within mapped MMIO.
    unsafe { ptr::read_volatile((base + offset) as *const T) }
}

fn write<T>(base: u64, offset: u64, value: T) {
    // SAFETY: callers use the register's natural width within mapped MMIO.
    unsafe { ptr::write_volatile((base + offset) as *mut T, value) }
}

fn reset(common: u64) -> bool {
    write(common, 20, 0u8);
    let start = now();
    let timeout = timeout_cycles();
    while read::<u8>(common, 20) != 0 {
        if now().wrapping_sub(start) >= timeout {
            return false;
        }
        core::hint::spin_loop();
    }
    true
}

struct Region {
    base: u64,
    length: u64,
}

impl Region {
    fn map(&self, window: u64, offset: u64, bytes: u64, alignment: u64) -> Option<u64> {
        if offset.checked_add(bytes)? > self.length {
            return None;
        }
        let address = self.base.checked_add(offset)?;
        let end = address.checked_add(bytes)?;
        if address % alignment != 0 {
            return None;
        }
        let page = address & !(PAGE - 1);
        let span = end - page;
        if span > 2 * PAGE {
            return None;
        }
        paging::map_boot_mmio(window, page, span as usize).then_some(window + (address - page))
    }
}

fn capabilities(device: &pci::Device) -> Option<(Region, Region, u64)> {
    if pci::config_read_u16(device, 6)? & 0x10 == 0 {
        return None;
    }
    let mut offset = u16::from(pci::config_read_u8(device, 0x34)? & 0xfc);
    let (mut common, mut notify) = (None, None);
    // PCI capabilities are allowed to point backward.
    for _ in 0..48 {
        if offset < 0x40 {
            break;
        }
        let next = u16::from(pci::config_read_u8(device, offset + 1)? & 0xfc);
        if pci::config_read_u8(device, offset)? == 9 {
            let length = u16::from(pci::config_read_u8(device, offset + 2)?);
            let kind = pci::config_read_u8(device, offset + 3)?;
            let minimum = match kind {
                1 => 16,
                2 => 20,
                _ => 0,
            };
            if minimum != 0 && length >= minimum && offset + length <= 256 {
                let bar = usize::from(pci::config_read_u8(device, offset + 4)?);
                if bar < 6 && device.bars[bar] != 0 && !device.bar_io[bar] {
                    let bar_offset = u64::from(pci::config_read_u32(device, offset + 8)?);
                    let region = Region {
                        base: device.bars[bar].checked_add(bar_offset)?,
                        length: u64::from(pci::config_read_u32(device, offset + 12)?),
                    };
                    if kind == 1 {
                        common = Some(region);
                    } else {
                        let multiplier = u64::from(pci::config_read_u32(device, offset + 16)?);
                        notify = Some((region, multiplier));
                    }
                }
            }
        }
        if common.is_some() && notify.is_some() {
            break;
        }
        offset = next;
    }
    let (notify, multiplier) = notify?;
    Some((common?, notify, multiplier))
}

fn queue_memory() -> *mut QueueMemory {
    ptr::addr_of_mut!(QUEUE).cast()
}

impl Transport {
    fn start(common: u64, notify_region: Region, multiplier: u64) -> Result<Self, &'static str> {
        let status = ACKNOWLEDGE | DRIVER;
        write(common, 20, ACKNOWLEDGE);
        write(common, 20, status);

        // Negotiate only VERSION_1. Use split rings and the baseline 2D
        // command set, including on devices that also offer 3D.
        write(common, 0, 1u32);
        if read::<u32>(common, 4) & 1 == 0 {
            return Err("VIRTIO_F_VERSION_1 unavailable");
        }
        write(common, 8, 0u32);
        write(common, 12, 0u32);
        write(common, 8, 1u32);
        write(common, 12, 1u32);
        let status = status | FEATURES_OK;
        write(common, 20, status);
        if read::<u8>(common, 20) & FEATURES_OK == 0 {
            return Err("virtio feature negotiation rejected");
        }

        write(common, 22, 0u16);
        if read::<u16>(common, 24) < QUEUE_SIZE || read::<u16>(common, 28) != 0 {
            return Err("control queue unavailable");
        }
        let notify_offset = u64::from(read::<u16>(common, 30)) * multiplier;
        let notify = notify_region
            .map(NOTIFY_WINDOW, notify_offset, 2, 2)
            .ok_or("invalid queue notification BAR")?;
        write(common, 24, QUEUE_SIZE);
        // SAFETY: the device is reset and this queue has yet to be enabled.
        unsafe {
            let dma = queue_memory();
            ptr::write_bytes(dma, 0, 1);
            ptr::write_volatile(ptr::addr_of_mut!((*dma).available.flags), NO_INTERRUPT);
            Self::queue_address(common, 32, ptr::addr_of!((*dma).descriptors) as u64);
            Self::queue_address(common, 40, ptr::addr_of!((*dma).available) as u64);
            Self::queue_address(common, 48, ptr::addr_of!((*dma).used) as u64);
        }
        fence(Ordering::SeqCst);
        write(common, 28, 1u16);
        write(common, 20, status | DRIVER_OK);
        Ok(Self {
            common,
            notify,
            avail_index: 0,
        })
    }

    fn queue_address(common: u64, offset: u64, address: u64) {
        write(common, offset, address as u32);
        write(common, offset + 4, (address >> 32) as u32);
    }

    fn command(
        &mut self,
        kind: u32,
        payload: &[u32],
        response_words: usize,
        expected: u32,
    ) -> Result<[u32; DISPLAY_WORDS], &'static str> {
        if read::<u8>(self.common, 20) & DEVICE_NEEDS_RESET != 0 {
            return Err("virtio device needs reset");
        }
        let dma = queue_memory();
        let slot = usize::from(self.avail_index % QUEUE_SIZE);
        let next = self.avail_index.wrapping_add(1);
        let mut response = [0; DISPLAY_WORDS];
        // SAFETY: only the compositor thread submits commands. One chain
        // can be in flight and this storage isn't reused until it completes.
        unsafe {
            let request = ptr::addr_of_mut!((*dma).request).cast::<u32>();
            ptr::write_bytes(request, 0, HEADER_WORDS);
            ptr::write(request, kind);
            // Keep the backing stable until the transfer actually finishes.
            ptr::write(request.add(1), FENCE);
            ptr::write(request.add(2), u32::from(next));
            ptr::copy_nonoverlapping(payload.as_ptr(), request.add(HEADER_WORDS), payload.len());
            let reply = ptr::addr_of_mut!((*dma).response).cast::<u32>();
            ptr::addr_of_mut!((*dma).descriptors).write([
                Descriptor {
                    address: request as u64,
                    length: ((HEADER_WORDS + payload.len()) * 4) as u32,
                    flags: DESC_NEXT,
                    next: 1,
                },
                Descriptor {
                    address: reply as u64,
                    length: (response_words * 4) as u32,
                    flags: DESC_WRITE,
                    next: 0,
                },
            ]);
            ptr::write_volatile(ptr::addr_of_mut!((*dma).available.ring[slot]), 0);
            fence(Ordering::Release);
            ptr::write_volatile(ptr::addr_of_mut!((*dma).available.index), next);
            fence(Ordering::SeqCst);
            write(self.notify, 0, 0u16);

            let start = now();
            let timeout = timeout_cycles();
            while ptr::read_volatile(ptr::addr_of!((*dma).used.index)) != next {
                if now().wrapping_sub(start) >= timeout {
                    return Err("control queue timed out");
                }
                core::hint::spin_loop();
            }
            fence(Ordering::Acquire);
            let [head, bytes] = ptr::read_volatile(ptr::addr_of!((*dma).used.ring[slot]));
            self.avail_index = next;
            if head != 0 || bytes != (response_words * 4) as u32 {
                return Err("unexpected control queue completion");
            }
            if ptr::read_volatile(reply) != expected {
                return Err("GPU rejected a control command");
            }
            if ptr::read_volatile(reply.add(1)) & FENCE == 0
                || ptr::read_volatile(reply.add(2)) != u32::from(next)
                || ptr::read_volatile(reply.add(3)) != 0
            {
                return Err("GPU did not acknowledge the command fence");
            }
            for (index, word) in response[..response_words].iter_mut().enumerate() {
                *word = ptr::read_volatile(reply.add(index));
            }
        }
        Ok(response)
    }

    fn control(&mut self, kind: u32, payload: &[u32]) -> Result<(), &'static str> {
        self.command(kind, payload, HEADER_WORDS, OK).map(|_| ())
    }
}

struct Gpu {
    transport: Transport,
    display: Display,
    pixels: Vec<u32>,
    scanout_set: bool,
    transfers: u64,
    error: Option<&'static str>,
}

static GPU: SpinLock<Option<Gpu>> = SpinLock::new(None);
static mut PROBE_ERROR: Option<&'static str> = None;

fn with_gpu<T>(action: impl FnOnce(&mut Option<Gpu>) -> T) -> T {
    // A process may write to the terminal from a syscall. Keep submissions
    // serialized even if that process runs on a different CPU.
    let flags = interrupts::irq_save();
    let result = action(&mut GPU.lock());
    interrupts::irq_restore(flags);
    result
}

impl Gpu {
    fn prepare(transport: &mut Transport, pixels: &mut Vec<u32>) -> Result<Display, &'static str> {
        let response = transport.command(GET_DISPLAY_INFO, &[], DISPLAY_WORDS, OK_DISPLAY_INFO)?;
        let display =
            Display::from_response(&response).ok_or("no enabled scanout with a supported mode")?;
        let count = display.bytes() as usize / 4;
        pixels
            .try_reserve_exact(count)
            .map_err(|_| "scanout allocation refused")?;
        pixels.resize(count, 0);
        transport.control(RESOURCE_CREATE_2D, &display.create())?;
        transport.control(
            RESOURCE_ATTACH_BACKING,
            &display.attach(pixels.as_ptr() as u64),
        )?;
        Ok(display)
    }

    fn present(&mut self, rect: Rect) -> Result<(), &'static str> {
        let rect = [
            rect.x as u32,
            rect.y as u32,
            rect.width as u32,
            rect.height as u32,
        ];
        self.transport
            .control(TRANSFER_TO_HOST_2D, &self.display.transfer(rect))?;
        if !self.scanout_set {
            self.transport
                .control(SET_SCANOUT, &self.display.set_scanout())?;
            self.scanout_set = true;
        }
        self.transport
            .control(RESOURCE_FLUSH, &protocol::flush(rect))?;
        self.transfers += 1;
        Ok(())
    }
}

fn open(device: &pci::Device) -> Result<Gpu, &'static str> {
    let (common_region, notify, multiplier) =
        capabilities(device).ok_or("modern PCI capabilities unavailable")?;
    let common = common_region
        .map(COMMON_WINDOW, 0, 56, 4)
        .ok_or("invalid common configuration BAR")?;
    let command =
        pci::enable_polled_mmio(device).ok_or("PCI memory and bus mastering unavailable")?;
    if !reset(common) {
        pci::restore_command(device, command);
        return Err("initial virtio reset timed out");
    }
    let mut pixels = Vec::new();
    let result = Transport::start(common, notify, multiplier).and_then(|mut transport| {
        let display = Gpu::prepare(&mut transport, &mut pixels)?;
        Ok((transport, display))
    });
    match result {
        Ok((transport, display)) => Ok(Gpu {
            transport,
            display,
            pixels,
            scanout_set: false,
            transfers: 0,
            error: None,
        }),
        Err(error) => {
            // A device which won't reset may still have a DMA reference.
            if !reset(common) {
                core::mem::forget(pixels);
            }
            pci::restore_command(device, command);
            Err(error)
        }
    }
}

pub fn init() {
    for index in 0..pci::info().devices {
        let Some(device) = pci::device(index) else {
            break;
        };
        if protocol::display_vendor(device.class, device.vendor, device.device_id)
            == Some("virtio-gpu")
        {
            match open(&device) {
                Ok(gpu) => with_gpu(|slot| *slot = Some(gpu)),
                Err(error) => unsafe { PROBE_ERROR = Some(error) },
            }
            // The primary desktop uses one virtio device and one scanout.
            break;
        }
    }
    let _ = info(&mut super::shell::Console);
}

pub fn target() -> Option<(Framebuffer, i32, i32)> {
    with_gpu(|slot| {
        let gpu = slot.as_mut()?;
        let width = gpu.display.width as i32;
        let height = gpu.display.height as i32;
        Some((
            Framebuffer {
                base: gpu.pixels.as_mut_ptr() as u64,
                stride: width,
                format: 1,
                mask: [0; 3],
            },
            width,
            height,
        ))
    })
}

pub fn flush(rect: Rect) {
    with_gpu(|slot| {
        let Some(gpu) = slot.as_mut() else {
            return;
        };
        if gpu.error.is_none() {
            if let Err(error) = gpu.present(rect) {
                reset(gpu.transport.common);
                gpu.error = Some(error);
            }
        }
    });
}

pub fn info(sink: &mut dyn fmt::Write) -> fmt::Result {
    let mut found = false;
    for index in 0..pci::info().devices {
        let Some(device) = pci::device(index) else {
            break;
        };
        if let Some(vendor) =
            protocol::display_vendor(device.class, device.vendor, device.device_id)
        {
            found = true;
            writeln!(
                sink,
                "[ gpu ] PCI {:02x}:{:02x}.{} {:04x}:{:04x} {} (class 03:{:02x})",
                device.bus,
                device.device,
                device.function,
                device.vendor,
                device.device_id,
                vendor,
                device.subclass
            )?;
        }
    }
    if !found {
        writeln!(sink, "[ gpu ] no PCI display controller found")?;
    }
    let report = with_gpu(|slot| {
        slot.as_ref()
            .map(|gpu| (gpu.display, gpu.scanout_set, gpu.transfers, gpu.error))
    });
    if let Some((display, active, count, error)) = report {
        writeln!(sink, "[ gpu ] virtio-gpu modern PCI | scanout {} {}x{} | {} | {} transfers | CPU composition",
            display.scanout, display.width, display.height,
            error.unwrap_or(if active { "active" } else { "resource ready" }), count)
    } else {
        if let Some(error) = unsafe { PROBE_ERROR } {
            writeln!(sink, "[ gpu ] virtio-gpu initialization failed: {}", error)?;
        }
        let screen = crate::splash::info();
        let scanout = if screen.valid && screen.base != 0 {
            "firmware framebuffer"
        } else {
            "no framebuffer available"
        };
        writeln!(sink, "[ gpu ] scanout: {}", scanout)
    }
}
