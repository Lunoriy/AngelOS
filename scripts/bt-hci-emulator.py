#!/usr/bin/env python3
"""Minimal HCI test controller for the AngelOS COM2 H4 transport.

This is a test double, not a Bluetooth radio. It speaks the HCI command/event
subset used by `kernel/src/bluetooth.rs` over a Unix socket connected to QEMU's
second 16550 UART. It deliberately contains no L2CAP/SDP/GATT or radio logic.
"""

import argparse
import os
import socket
import struct
import sys
import time


def read_exact(connection, length):
    data = b""
    while len(data) < length:
        chunk = connection.recv(length - len(data))
        if not chunk:
            raise EOFError
        data += chunk
    return data


def complete(connection, opcode, data=b""):
    payload = bytes([1]) + struct.pack("<H", opcode) + b"\x00" + data
    connection.sendall(bytes([0x04, 0x0E, len(payload)]) + payload)


def run(socket_path, log_path):
    try:
        os.unlink(socket_path)
    except FileNotFoundError:
        pass
    server = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    server.bind(socket_path)
    server.listen(1)
    server.settimeout(20)
    log = open(log_path, "w", encoding="utf-8") if log_path else None
    print("ready", flush=True)
    try:
        connection, _ = server.accept()
        # No read timeout: the kernel talks to COM2 only when the shell runs
        # `bluetooth init`, and the login gate can keep that away for longer
        # than any fixed idle limit.
        connection.settimeout(None)
        while True:
            packet_type = read_exact(connection, 1)[0]
            if packet_type != 0x01:
                # OVMF may write its boot console to COM2 before the kernel
                # initialises the HCI transport; discard that noise.
                continue
            header = read_exact(connection, 3)
            opcode = header[0] | (header[1] << 8)
            length = header[2]
            if opcode not in (0x0C03, 0x1001, 0x1009, 0x1005, 0x0C01):
                # Resynchronise after a stray 0x01 byte in OVMF output rather
                # than answering a fabricated command.
                continue
            params = read_exact(connection, length)
            if log:
                log.write(f"cmd {opcode:#06x} [{params.hex()}]\n")
                log.flush()
            if opcode == 0x0C03:  # Reset
                complete(connection, opcode)
            elif opcode == 0x1001:  # Read Local Version
                complete(connection, opcode, bytes([0x0B, 0x00, 0x01, 0x0B, 0xFF, 0xFF, 0x00, 0x01]))
            elif opcode == 0x1009:  # Read BD_ADDR
                complete(connection, opcode, bytes([0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0x01]))
            elif opcode == 0x1005:  # Read Buffer Size
                complete(connection, opcode, struct.pack("<H", 1024) + bytes([64]) + struct.pack("<H", 8) + struct.pack("<H", 4))
            elif opcode == 0x0C01:  # Set Event Mask
                complete(connection, opcode)
            else:
                complete(connection, opcode, b"\x01")  # unknown command
    except (EOFError, ConnectionResetError, socket.timeout):
        pass
    finally:
        if log:
            log.close()
        server.close()
        try:
            os.unlink(socket_path)
        except FileNotFoundError:
            pass


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--socket", required=True)
    parser.add_argument("--log", default="")
    args = parser.parse_args()
    run(args.socket, args.log)
    return 0


if __name__ == "__main__":
    sys.exit(main())
