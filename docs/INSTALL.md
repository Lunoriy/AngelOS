# Install AngelOS to a disk

Boot the ISO (`dist/AngelOS-<version>-x86_64.iso`) in UEFI mode with Secure Boot off. Log in as root, then at the shell:

```
install list      # show AHCI ATA disks: model, MiB, sectors, boot disk
install           # interactive prompt
install 0         # ask for the typed word ERASE
install 0 ERASE   # unattended one-liner: ERASE is the typed confirmation
```

The installer refuses a target that carries the running AngelOS boot signature, disks smaller than 128 MiB, and any write without the exact word `ERASE`. It formats the whole chosen disk as GPT with a 64 MiB FAT32 EFI System Partition (`/EFI/BOOT/BOOTX64.EFI`, `/EFI/BOOT/KERNEL.ELF`) and an `AngelData` partition holding a fresh AngelFS volume. It flushes, reads the files back by CRC-32 and mounts the volume to verify it, then tells you to remove the ISO and boot the target disk.

After booting the target disk alone, set the root password on the first boot, run `angelfs mount /mnt`, and write files under `/mnt`; they survive a reboot.

## Limits

- Whole disk only: all partitions and any other operating system on the target are erased. There is no dual-boot or data preservation.
- Secure Boot is not supported: the loader and kernel are not signed by UEFI tools.
- Only AHCI ATA disks are listed and writable; a target without an AHCI port is not shown.
- Proof in QEMU/OVMF: `bash scripts/install-disk-proof.sh dist/AngelOS-0.1.0-x86_64.iso`, screenshot `docs/images/install-disk-target.png`. Real SATA hardware still needs to be tried by hand.
