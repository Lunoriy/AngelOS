#!/usr/bin/env python3
"""Host-side echo servers for the guest socket probe.

TCP echo on 127.0.0.1:47201, UDP echo on 127.0.0.1:47202, and a client for
the guest TCP server forwarded by QEMU hostfwd on 127.0.0.1:47203. The guest
probe first sends a UDP datagram to 127.0.0.1:47205 so the client only connects
after the guest listener is ready. The script runs until it is stopped; the
guest probe and QEMU proof scripts start it before the VM and kill it
afterwards.
"""

import argparse
import socket
import socketserver
import sys
import threading
import time


class TcpEchoHandler(socketserver.BaseRequestHandler):
    def handle(self):
        peer = "%s:%d" % self.client_address
        print("echo tcp connection %s" % peer, flush=True)
        while True:
            data = self.request.recv(4096)
            if not data:
                break
            self.request.sendall(data)
        print("echo tcp close %s" % peer, flush=True)


class TcpEchoServer(socketserver.ThreadingTCPServer):
    allow_reuse_address = True
    daemon_threads = True

    def handle_error(self, request, client_address):
        print("echo tcp error %s: %s" % (client_address, sys.exc_info()[1]), flush=True)


def udp_echo(port, stop):
    sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    sock.bind(("127.0.0.1", port))
    sock.settimeout(0.2)
    print("echo udp listening 127.0.0.1:%d" % port, flush=True)
    try:
        while not stop.is_set():
            try:
                data, address = sock.recvfrom(65535)
            except socket.timeout:
                continue
            print("echo udp %s:%d %d bytes" % (address[0], address[1], len(data)), flush=True)
            sock.sendto(data, address)
    finally:
        sock.close()


def guest_server_client(port, wait_seconds):
    deadline = time.monotonic() + wait_seconds
    for index, payload in ((1, b"host-one"), (2, b"host-two")):
        while True:
            if time.monotonic() > deadline:
                raise RuntimeError("guest server connection %d did not complete" % index)
            try:
                with socket.create_connection(("127.0.0.1", port), timeout=0.5) as client:
                    client.settimeout(2.0)
                    client.sendall(payload)
                    received = b""
                    while len(received) < len(payload):
                        chunk = client.recv(len(payload) - len(received))
                        if not chunk:
                            break
                        received += chunk
                    if received == payload:
                        print("guest server connection %d ok" % index, flush=True)
                        break
                    print("guest server connection %d mismatch %r" % (index, received), flush=True)
            except OSError:
                pass
            time.sleep(0.05)
    print("guest server two connections ok", flush=True)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--tcp-port", type=int, default=47201)
    parser.add_argument("--udp-port", type=int, default=47202)
    parser.add_argument("--guest-port", type=int, default=47203)
    parser.add_argument("--control-port", type=int, default=47205)
    parser.add_argument("--guest-wait", type=float, default=600.0)
    args = parser.parse_args()

    tcp = TcpEchoServer(("127.0.0.1", args.tcp_port), TcpEchoHandler)
    threading.Thread(target=tcp.serve_forever, kwargs={"poll_interval": 0.05}, daemon=True).start()
    print("echo tcp listening 127.0.0.1:%d" % args.tcp_port, flush=True)

    stop = threading.Event()
    threading.Thread(target=udp_echo, args=(args.udp_port, stop), daemon=True).start()

    control = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    control.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    control.bind(("127.0.0.1", args.control_port))
    print("control udp listening 127.0.0.1:%d" % args.control_port, flush=True)

    failures = []

    def run_client():
        try:
            guest_server_client(args.guest_port, args.guest_wait)
        except Exception as error:  # report and fail the background thread
            failures.append(error)
            print("guest server client failed: %s" % error, flush=True)

    def wait_for_guest_server():
        try:
            data, address = control.recvfrom(65536)
            print("control signal %r from %s:%d" % (data, address[0], address[1]), flush=True)
            if data == b"guest-server-ready":
                run_client()
        except OSError:
            pass

    threading.Thread(target=wait_for_guest_server, daemon=True).start()
    print("socket-echo: ready", flush=True)

    try:
        while not failures:
            time.sleep(0.5)
    except KeyboardInterrupt:
        pass
    finally:
        stop.set()
        tcp.shutdown()
        tcp.server_close()
        control.close()
    return 1 if failures else 0


if __name__ == "__main__":
    raise SystemExit(main())
