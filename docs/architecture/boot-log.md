# Boot log

The kernel writes its boot log into `/var/log/boot.log` on the AngelFS volume. A
machine that fails before anyone attaches a serial cable still leaves a record
on the disk.

## What the log holds

Every line that reaches `serial::emit` — the console writer behind `kprintln!`
and the `dlog_*` macros — is also buffered in a 4 KiB static ring in
`kernel/src/log.rs`. The ring flushes to the volume when half of it holds
complete lines, on an explicit `log::flush()`, and once at the end of the boot
path, before the scheduler starts the shell.

Nothing else mounts the AngelFS volume during the boot path, so that last flush
mounts the volume itself and detaches it again afterwards. The shell still finds
the volume unmounted, `angelfs format` still runs, and a machine without a
formatted volume gets no write and no complaint.

Each boot starts with a marker line and continues after the previous content:

```
=== boot 3, 41230 ticks ===
[ core ] loader       kernel entry reached
...
=== boot 2, 39877 ticks ===
...
```

The number counts the markers already in the file, so it grows by one per boot.
`ticks` is the timer tick count when the boot path ends.

## The cap

`log::CAP_BYTES` is 256 KiB. When a flush would push the file past the cap, the
oldest half of the file is dropped, the cut lands on a line boundary, and the
marker and the new lines follow. The file is replaced in one AngelFS commit, so
a truncation never leaves half a file behind.

The kernel clamps the cap to what the volume can take today:
`min(256 KiB, angelfs::MAX_FILE_BYTES, vfs::FILE_CONTENT_MAX)`. All three are
256 KiB in format version 2, so the effective cap is 256 KiB and the boot log
fits the volume's per-file limit. The VFS mirror keeps only the log's size and
reads its content from AngelFS block-wise. The ring and the truncation rules
are the same either way, and `tests/boot_log.rs` proves them at the full
256 KiB.

## Failure and silence

- No mounted volume and no formatted volume: the sink writes nothing, prints
  nothing and keeps buffering. The serial output is all there is, exactly as
  before this feature.
- A write failure: one line, once, on the serial port —

  ```
  [ log ] cannot write /var/log/boot.log: device I/O failed
  ```

  — and the sink switches off for the rest of the boot. There is no retry and no
  spin, because a writer that hangs the machine is worse than no log.

## Reading it after a failed boot

From the shell on the same machine:

```
vfs mount /mnt
cat /mnt/var/log/boot.log
```

From another machine, mount the `AngelData` partition and read the volume with
`libs/angelfs`; `angelfs fsck` still runs offline and reports the same files.

The interesting part of a failed boot is at the bottom: the last lines before the
fault, and the marker of the boot that produced them.

## For a shell command later

`log::flush()` writes the ring now and returns `Err` with the reason when the
volume is gone; `log::path()` returns `/var/log/boot.log`.
