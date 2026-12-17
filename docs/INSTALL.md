# Install AngelOS to a disk

Boot the ISO (`dist/AngelOS-<version>-x86_64.iso`) in UEFI mode with Secure Boot off. Log in as root, then at the shell:

```
install list      # show SATA and NVMe disks with type, model, size and boot flag
install           # interactive prompt
install 0         # ask for the typed word ERASE
install 0 ERASE   # unattended one-liner: ERASE is the typed confirmation
```

The list puts SATA disks first and NVMe namespaces after them. Each row has a `sata` or `nvme` label, its exact size in MiB or GiB (and bytes), and `BOOT DISK` when it carries the running AngelOS boot signature. The installer refuses a boot disk on either bus, disks smaller than 128 MiB, and any write without the exact word `ERASE`. It formats the whole chosen disk as GPT with a 64 MiB FAT32 EFI System Partition (`/EFI/BOOT/BOOTX64.EFI`, `/EFI/BOOT/KERNEL.ELF`) and an `AngelData` partition holding a fresh AngelFS volume. Progress lines report the partition table, ESP, boot loader, kernel, data partition and verification. It flushes, reads the files back by CRC-32 and mounts the volume to verify it, then tells you to remove the ISO and boot the target disk. A failed step prints `FAIL` with its cause.

After booting the target disk alone, set the root password on the first boot, run `angelfs mount /mnt`, and write files under `/mnt`; they survive a reboot.

## Limits

- Whole disk only: all partitions and any other operating system on the target are erased. There is no dual-boot or data preservation.
- Secure Boot is not supported: the loader and kernel are not signed by UEFI tools.
- NVMe support uses the existing namespace 1 driver and 512-byte LBA format. Other namespaces and non-512-byte formats are not listed as targets.
- Proof in QEMU/OVMF: `bash scripts/install-disk-proof.sh dist/AngelOS-0.1.0-x86_64.iso`. It installs and boots both a SATA disk and a 1 GiB NVMe namespace; the screenshot is `docs/images/install-nvme-target.png` and the serial log is `docs/images/install-nvme-serial.log`. Real SATA and NVMe hardware still needs to be tried by hand.

## First start

After the installed disk boots, the first-start wizard asks for a keyboard layout
(`us` or `de`), hostname, time zone (`UTC` or `Europe/Berlin`) and the first
administrator account. Passwords are masked and stored as salted PBKDF2 hashes.
The RTC is kept in UTC. The setup marker prevents the wizard from running again;
root can run `setup` later to change these choices. The live ISO retains its
`angel` account for the live session; installed systems have no default login.
