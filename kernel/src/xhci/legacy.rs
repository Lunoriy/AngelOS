// xHCI extended capabilities and firmware ownership handoff.

const USB_LEGACY_SUPPORT: u8 = 1;
const BIOS_OWNED: u32 = 1 << 16;
const OS_OWNED: u32 = 1 << 24;
const EXT_CAP_LIMIT: u64 = 1 << 20;
const HANDOFF_TIMEOUT_US: u64 = 1_000_000;

fn take_ownership(ctl: &Controller, hccparams1: u32) -> Result<(), &'static str> {
    // xECP is a DWORD offset from BAR0. Each NEXT field is a DWORD offset
    // from the current extended capability.
    let mut offset = ((hccparams1 >> 16) as u64) * 4;
    for _ in 0..256 {
        if offset == 0 {
            return Ok(());
        }
        if offset < 0x20 || offset + 8 > EXT_CAP_LIMIT {
            return Err("xHCI extended capability is outside BAR0 limit");
        }
        let page = offset & !0xfff;
        if !paging::map_mmio(ctl.base + page, 4096) {
            return Err("xHCI extended capability mapping failed");
        }
        let header = ctl.read32(ctl.base, offset);
        if header as u8 == USB_LEGACY_SUPPORT {
            ctl.write32(ctl.base, offset, header | OS_OWNED);
            if ctl
                .wait_bits(ctl.base, offset, BIOS_OWNED, false, HANDOFF_TIMEOUT_US)
                .is_none()
            {
                return Err("firmware kept xHCI BIOS ownership");
            }
            // USBLEGCTLSTS has SMI enables in its low half and write-one-to-
            // clear SMI status in its high half. Clear both after handoff.
            let smi = ctl.read32(ctl.base, offset + 4);
            ctl.write32(ctl.base, offset + 4, smi & 0xffff_0000);
            kprintln!("[ xhci ] handoff     OS owns controller");
            return Ok(());
        }
        let next = ((header >> 8) & 0xff) as u64 * 4;
        if next == 0 {
            return Ok(());
        }
        offset = offset.checked_add(next).ok_or("xHCI extended capability overflow")?;
    }
    Err("xHCI extended capability list is too long")
}
