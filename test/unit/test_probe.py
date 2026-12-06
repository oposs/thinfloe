#!/usr/bin/env python3
"""Offline tests for thinfloe-probe, the root service behind the menu's VPN readings.

The script has no .py extension, so it is loaded through importlib like
thinfloe-network. wg is a fake script that records its calls; /sys/class/net is
a directory built here.
"""

import importlib.machinery
import io
import importlib.util
import os
import socket
import stat
import struct
import sys
import tempfile
import time
import unittest
from pathlib import Path
from unittest import mock

REPO = Path(__file__).resolve().parents[2]
SCRIPT = REPO / "overlay" / "usr" / "libexec" / "thinfloe" / "thinfloe-probe"

PRIV = "PRIVATEKEYPRIVATEKEYPRIVATEKEYPRIVATEKEY0="
PSK1 = "PRESHAREDONEPRESHAREDONEPRESHAREDONE00="
PSK2 = "PRESHAREDTWOPRESHAREDTWOPRESHAREDTWO00="
PUB = "SERVERPUBSERVERPUBSERVERPUBSERVERPUB000="
PEER1 = "PEERONEPEERONEPEERONEPEERONEPEERONE000="
PEER2 = "PEERTWOPEERTWOPEERTWOPEERTWOPEERTWO000="
DUMP = (
    f"{PRIV}\t{PUB}\t51820\t0xca6c\n"
    f"{PEER1}\t{PSK1}\t192.0.2.1:51820\t0.0.0.0/0\t1700000000\t1234\t5678\toff\n"
    f"{PEER2}\t{PSK2}\t(none)\t10.0.0.2/32\t0\t0\t0\toff\n"
)


def load_tool():
    # The tool sits in overlay/, which ships; no bytecode may land there.
    sys.dont_write_bytecode = True
    loader = importlib.machinery.SourceFileLoader("thinfloe_probe", str(SCRIPT))
    spec = importlib.util.spec_from_loader("thinfloe_probe", loader)
    module = importlib.util.module_from_spec(spec)
    loader.exec_module(module)
    return module


pr = load_tool()


class Base(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(prefix="tf-probe-")
        self.addCleanup(self.tmp.cleanup)
        self.dir = Path(self.tmp.name)

    def want(self, text, age=0.0):
        p = self.dir / "want"
        p.write_text(text)
        t = 1_000_000.0 - age
        os.utime(p, (t, t))
        return str(p)

    def fake_wg(self, output=DUMP):
        calls = self.dir / "wg-calls"
        out = self.dir / "wg-out"
        out.write_text(output)
        script = self.dir / "wg"
        script.write_text(f'#!/bin/sh\necho "$@" >> {calls}\ncat {out}\n')
        script.chmod(0o755)
        return str(script), calls

    def make_sys(self, with_wg=True):
        root = self.dir / "sys"
        root.mkdir(exist_ok=True)
        if with_wg:
            st = root / "wg0" / "statistics"
            st.mkdir(parents=True)
            (root / "wg0" / "flags").write_text("0x91\n")
            for name, v in (("rx_errors", 1), ("tx_errors", 2), ("rx_dropped", 3), ("tx_dropped", 4)):
                (st / name).write_text(f"{v}\n")
        return str(root)

    def env(self, want, sys_net, wg, out):
        return mock.patch.dict(os.environ, {
            "TF_PROBE_WANT": want, "TF_PROBE_SYS": sys_net,
            "TF_PROBE_WG": wg, "TF_PROBE_OUT": out})


class ReadWantTests(Base):
    NOW = 1_000_000.0

    def test_read_want(self):
        self.assertEqual(pr.read_want(self.want("vpn\n"), self.NOW), {"vpn"})
        self.assertEqual(pr.read_want(self.want("vpn\nall\n"), self.NOW), {"vpn", "all"})
        self.assertEqual(pr.read_want(self.want("vpn\nbogus\nALL\n"), self.NOW), {"vpn"})
        self.assertEqual(pr.read_want(str(self.dir / "missing"), self.NOW), set())

    def test_stale_want(self):
        self.assertEqual(pr.read_want(self.want("vpn\n", age=31), self.NOW), set())
        self.assertEqual(pr.read_want(self.want("vpn\n", age=29), self.NOW), {"vpn"})

    def test_a_want_from_the_future_is_stale_too(self):
        # A clock set back must not keep the pings going for ever.
        self.assertEqual(pr.read_want(self.want("vpn\n", age=-31), self.NOW), set())
        self.assertEqual(pr.read_want(self.want("vpn\n", age=-29), self.NOW), {"vpn"})

    def test_symlink_ignored(self):
        real = self.want("vpn\n")
        link = self.dir / "link"
        link.symlink_to(real)
        self.assertEqual(pr.read_want(str(link), self.NOW), set())

    def test_fifo_ignored_without_blocking(self):
        fifo = self.dir / "fifo"
        os.mkfifo(fifo)
        self.assertEqual(pr.read_want(str(fifo), self.NOW), set())

    def test_reads_only_first_256_bytes(self):
        path = self.want("vpn\n" + "x" * 252 + "all\n" + "y" * 1_000_000)
        self.assertEqual(pr.read_want(path, self.NOW), {"vpn"})


class ParseTests(Base):
    def test_parse_dump(self):
        fwmark, peers = pr.parse_dump(DUMP)
        self.assertEqual(fwmark, 0xCA6C)
        self.assertEqual(peers, [
            {"public_key": PEER1, "endpoint": "192.0.2.1:51820", "allowed_ips": "0.0.0.0/0",
             "handshake": 1700000000, "rx": 1234, "tx": 5678},
            {"public_key": PEER2, "endpoint": "-", "allowed_ips": "10.0.0.2/32",
             "handshake": 0, "rx": 0, "tx": 0},
        ])

    def test_fwmark_off(self):
        fwmark, peers = pr.parse_dump(f"{PRIV}\t{PUB}\t51820\toff\n")
        self.assertIsNone(fwmark)
        self.assertEqual(peers, [])

    def test_no_key_in_output(self):
        fwmark, peers = pr.parse_dump(DUMP)
        text = pr.render(1700000100, "up", fwmark, (1, 2, 3, 4), peers, [])
        for secret in (PRIV, PSK1, PSK2):
            self.assertNotIn(secret, text)
            self.assertFalse(any(secret in str(v) for p in peers for v in p.values()))

    def test_render_format(self):
        fwmark, peers = pr.parse_dump(DUMP)
        text = pr.render(1700000100, "up", fwmark, (1, 2, 3, 4), peers, [])
        self.assertEqual(text, (
            "time\t1700000100\n"
            "wg\tup\t51820\t1\t2\t3\t4\n" +  # fwmark 0xca6c is 51820
            f"peer\t{PEER1}\t192.0.2.1:51820\t1700000000\t1234\t5678\n"
            f"peer\t{PEER2}\t-\t0\t0\t0\n"))

    def test_render_no_fwmark(self):
        text = pr.render(5, "down", None, (0, 0, 0, 0), [], [])
        self.assertEqual(text, "time\t5\nwg\tdown\t-\t0\t0\t0\t0\n")


class StepTests(Base):
    def test_step_idle_without_want(self):
        wg, calls = self.fake_wg()
        out = self.dir / "probe"
        out.write_text("old\n")
        with self.env(str(self.dir / "nowant"), self.make_sys(), wg, str(out)):
            self.assertFalse(pr.step(1_000_000.0))
        self.assertFalse(out.exists())
        self.assertFalse(calls.exists())

    def test_idle_without_want_and_without_file(self):
        wg, calls = self.fake_wg()
        out = self.dir / "probe"
        with self.env(str(self.dir / "nowant"), self.make_sys(), wg, str(out)):
            self.assertFalse(pr.step(1_000_000.0))
        self.assertFalse(out.exists())

    def test_step_writes_atomically_0644(self):
        wg, calls = self.fake_wg()
        out = self.dir / "probe"
        old = os.umask(0o077)
        self.addCleanup(os.umask, old)
        with self.env(self.want("vpn\n"), self.make_sys(), wg, str(out)):
            self.assertTrue(pr.step(1_000_000.0))
        self.assertEqual(stat.S_IMODE(out.stat().st_mode), 0o644)
        self.assertEqual(calls.read_text().strip(), "show wg0 dump")
        text = out.read_text()
        self.assertTrue(text.startswith("time\t1000000\nwg\tup\t"))
        self.assertIn(f"peer\t{PEER1}\t", text)
        for secret in (PRIV, PSK1, PSK2):
            self.assertNotIn(secret, text)
        self.assertEqual([p.name for p in self.dir.iterdir() if p.name.startswith("probe")], ["probe"])

    def test_absent_interface(self):
        wg, calls = self.fake_wg()
        out = self.dir / "probe"
        with self.env(self.want("vpn\n"), self.make_sys(with_wg=False), wg, str(out)):
            self.assertTrue(pr.step(1_000_000.0))
        self.assertFalse(calls.exists())
        self.assertEqual(out.read_text(), "time\t1000000\nwg\tabsent\t-\t0\t0\t0\t0\n")

    def test_wg_failure_raises_and_keeps_old_file(self):
        script = self.dir / "wg"
        script.write_text("#!/bin/sh\nexit 1\n")
        script.chmod(0o755)
        out = self.dir / "probe"
        out.write_text("old\n")
        with self.env(self.want("vpn\n"), self.make_sys(), str(script), str(out)):
            with self.assertRaises(Exception):
                pr.step(1_000_000.0)
        self.assertEqual(out.read_text(), "old\n")


ROUTE = (
    "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT\n"
    "wg0\t00000000\t0100000A\t0003\t0\t0\t0\t00000000\t0\t0\t0\n"
    "eth0\t00000000\t0102A8C0\t0003\t0\t0\t200\t00000000\t0\t0\t0\n"
    "wlan0\t00000000\t0101A8C0\t0003\t0\t0\t100\t00000000\t0\t0\t0\n"
    "eth0\t0002A8C0\t00000000\t0001\t0\t0\t200\t00FFFFFF\t0\t0\t0\n"
)


class FakeSock:
    def __init__(self, family, log):
        self.family = family
        self.opts = []
        self.sent = []
        self.queue = []
        self.closed = False
        log.append(self)

    def setsockopt(self, level, opt, value):
        self.opts.append((level, opt, value))

    def setblocking(self, flag):
        pass

    def sendto(self, data, addr):
        self.sent.append((data, addr))
        return len(data)

    def recvfrom(self, n):
        if not self.queue:
            raise BlockingIOError(11, "Resource temporarily unavailable")
        return self.queue.pop(0)

    def close(self):
        self.closed = True


def echo_reply(sent_packet, family, src):
    """The answer to an echo request packet, as a raw socket delivers it."""
    ident, seq = struct.unpack("!HH", sent_packet[4:8])
    if family == 4:
        ip = bytes([0x45]) + bytes(19)
        return ip + struct.pack("!BBHHH", 0, 0, 0, ident, seq), (src, 0)
    return struct.pack("!BBHHH", 129, 0, 0, ident, seq), (src, 0, 0, 0)


class RouteDnsTargetTests(unittest.TestCase):
    def test_default_gateway(self):
        self.assertEqual(pr.default_gateway(ROUTE), "192.168.1.1")

    def test_default_gateway_none(self):
        only_wg = ROUTE.splitlines()[0] + "\n" + ROUTE.splitlines()[1] + "\n"
        self.assertIsNone(pr.default_gateway(only_wg))
        self.assertIsNone(pr.default_gateway(""))

    def test_vpn_dns_inside_allowed_ips(self):
        conf = "[Interface]\nAddress = 10.8.0.5/24\nDNS = 1.1.1.1, 10.8.0.1, corp\n"
        self.assertEqual(pr.vpn_dns(conf, ["10.8.0.0/24"]), "10.8.0.1")
        self.assertIsNone(pr.vpn_dns(conf, ["172.16.0.0/12"]))
        self.assertIsNone(pr.vpn_dns("[Interface]\n", ["0.0.0.0/0"]))
        v6 = "[Interface]\nDNS = 9.9.9.9, fd00::53\n"
        self.assertEqual(pr.vpn_dns(v6, ["fd00::/8"]), "fd00::53")

    def test_targets_by_want(self):
        peers = [{"endpoint": "192.0.2.1:51820"}, {"endpoint": "[2001:db8::1]:51820"},
                 {"endpoint": "-"}]
        allw = pr.targets({"all"}, "192.168.1.1", peers, "10.8.0.1", 0xCA6C)
        self.assertEqual([(t.id, t.address, t.mark) for t in allw], [
            ("gateway", "192.168.1.1", None),
            ("vpn-endpoint", "192.0.2.1", 0xCA6C),
            ("vpn-endpoint", "2001:db8::1", 0xCA6C),
            ("vpn-dns", "10.8.0.1", None)])
        vpn = pr.targets({"vpn"}, "192.168.1.1", peers, None, None)
        self.assertEqual([(t.id, t.address, t.mark) for t in vpn], [
            ("vpn-endpoint", "192.0.2.1", None), ("vpn-endpoint", "2001:db8::1", None)])
        self.assertEqual(pr.targets(set(), "192.168.1.1", peers, "10.8.0.1", None), [])

    def test_two_peers_on_one_endpoint_are_one_target(self):
        peers = [{"endpoint": "192.0.2.1:51820"}, {"endpoint": "192.0.2.1:51821"}]
        ts = pr.targets({"vpn"}, None, peers, None, None)
        self.assertEqual([(t.id, t.address) for t in ts], [("vpn-endpoint", "192.0.2.1")])


class PingerTests(unittest.TestCase):
    def make(self):
        log = []
        pinger = pr.Pinger(lambda family: FakeSock(family, log),
                           select_fn=lambda r, w, x, t: (
                               [s for s in r if s.queue], [], []))
        return pinger, log

    def test_endpoint_socket_carries_the_mark(self):
        pinger, log = self.make()
        ts = [pr.Target("gateway", "192.168.1.1", None),
              pr.Target("vpn-endpoint", "192.0.2.1", 0xCA6C),
              pr.Target("vpn-dns", "10.8.0.1", None)]
        pinger.send_all(ts)
        marked = [s for s in log if (socket.SOL_SOCKET, 36, 0xCA6C) in s.opts]
        self.assertEqual(len(log), 2)
        self.assertEqual(len(marked), 1)
        self.assertEqual([a for _, a in marked[0].sent], [("192.0.2.1", 0)])
        unmarked = [s for s in log if s not in marked][0]
        self.assertEqual(unmarked.opts, [])
        self.assertEqual(len(unmarked.sent), 2)

    def test_collect_matches_ident_seq_and_source(self):
        pinger, log = self.make()
        a = pr.Target("gateway", "192.168.1.1", None)
        b = pr.Target("vpn-dns", "10.8.0.1", None)
        pinger.send_all([a, b])
        sock = log[0]
        pkt_a, pkt_b = sock.sent[0][0], sock.sent[1][0]
        sock.queue.append(echo_reply(pkt_a, 4, "192.168.1.1"))
        sock.queue.append(echo_reply(pkt_b, 4, "10.9.9.9"))  # wrong source
        rtts = pinger.collect(time.monotonic() + 1)
        self.assertEqual(set(rtts), {("gateway", "192.168.1.1")})
        self.assertGreaterEqual(rtts[("gateway", "192.168.1.1")], 0)

    def test_idents_follow_the_targets_and_the_pid(self):
        with mock.patch.object(pr.os, "getpid", return_value=0x4321):
            pinger, log = self.make()
        a = pr.Target("gateway", "192.168.1.1", None)
        b = pr.Target("vpn-dns", "10.8.0.1", None)
        pinger.send_all([a, b])
        idents = [struct.unpack("!H", p[4:6])[0] for p, _ in log[0].sent]
        self.assertEqual(idents, [0x4322, 0x4323])
        pinger.send_all([b])
        self.assertEqual(set(pinger.idents), {(b.id, b.address)})
        pinger.send_all([a, b])
        ident_a = struct.unpack("!H", log[0].sent[-2][0][4:6])[0]
        self.assertNotIn(ident_a, (0x4322, 0x4323))

    def test_a_socket_with_an_old_mark_is_closed(self):
        pinger, log = self.make()
        pinger.send_all([pr.Target("vpn-endpoint", "192.0.2.1", 1)])
        pinger.send_all([pr.Target("vpn-endpoint", "192.0.2.1", 2)])
        self.assertEqual(len(log), 2)
        self.assertTrue(log[0].closed)
        self.assertFalse(log[1].closed)
        self.assertEqual(list(pinger.socks), [(4, 2)])

    def test_collect_waits_no_longer_than_the_deadline(self):
        waits = []
        log = []

        def select_fn(r, w, x, t):
            waits.append(t)
            return [], [], []
        pinger = pr.Pinger(lambda family: FakeSock(family, log), select_fn=select_fn)
        pinger.send_all([pr.Target("gateway", "192.168.1.1", None)])
        self.assertEqual(pinger.collect(time.monotonic() - 0.1), {})
        self.assertEqual(waits, [])
        pinger.collect(time.monotonic() + 0.3)
        self.assertEqual(len(waits), 1)
        self.assertTrue(0 < waits[0] <= 0.3)

    def test_collect_ipv6(self):
        pinger, log = self.make()
        t = pr.Target("vpn-dns", "fd00::53", None)
        pinger.send_all([t])
        log[0].queue.append(echo_reply(log[0].sent[0][0], 6, "fd00::53"))
        self.assertEqual(set(pinger.collect(time.monotonic() + 1)), {("vpn-dns", "fd00::53")})


class CountsTests(unittest.TestCase):
    def test_counts_and_answered_ever(self):
        counts = pr.Counts()
        t = pr.Target("vpn-endpoint", "192.0.2.1", None)
        for _ in range(12):
            counts.update([t], {})
        self.assertEqual(counts.get(t), (12, 0, 0))
        counts.update([t], {(t.id, t.address): 1500})
        counts.update([t], {})
        self.assertEqual(counts.get(t), (14, 1, 1))
        counts.update([], {})  # target disappears: forgotten
        counts.update([t], {})
        self.assertEqual(counts.get(t), (1, 0, 0))

    def test_ping_lines_format(self):
        counts = pr.Counts()
        a = pr.Target("gateway", "192.168.1.1", None)
        counts.update([a], {("gateway", "192.168.1.1"): 1234})
        self.assertEqual(pr.ping_lines([a], {("gateway", "192.168.1.1"): 1234}, counts),
                         [("gateway", "192.168.1.1", 1234, 1, 1, 1)])

    def test_a_lost_answer_is_dash(self):
        counts = pr.Counts()
        a = pr.Target("gateway", "192.168.1.1", None)
        counts.update([a], {("gateway", "192.168.1.1"): 800})
        counts.update([a], {})
        lines = pr.ping_lines([a], {}, counts)
        text = pr.render(5, "up", None, (0, 0, 0, 0), [], lines)
        self.assertTrue(text.endswith("ping\tgateway\t192.168.1.1\t-\t2\t1\t1\n"))


class StepPingTests(Base):
    def test_step_with_prober_writes_ping_lines(self):
        wg, _ = self.fake_wg()
        out = self.dir / "probe"
        route = self.dir / "route"
        route.write_text(ROUTE)
        log = []
        prober = pr.Prober(pr.Pinger(lambda f: FakeSock(f, log),
                                     select_fn=lambda r, w, x, t: ([], [], [])))
        with self.env(self.want("all\n"), self.make_sys(), wg, str(out)), \
                mock.patch.dict(os.environ, {"TF_PROBE_ROUTE": str(route),
                                             "TF_PROBE_CONF": str(self.dir / "none")}):
            self.assertTrue(pr.step(1_000_000.0, prober=prober))
        text = out.read_text()
        self.assertIn("ping\tgateway\t192.168.1.1\t-\t1\t0\t0\n", text)
        self.assertIn("ping\tvpn-endpoint\t192.0.2.1\t-\t1\t0\t0\n", text)


class StepWantTests(Base):
    def run_step(self, want, prober):
        wg, _ = self.fake_wg()
        route = self.dir / "route"
        route.write_text(ROUTE)
        if not hasattr(self, "sys_net"):
            self.sys_net = self.make_sys()
        with self.env(want, self.sys_net, wg, str(self.dir / "probe")), \
                mock.patch.dict(os.environ, {"TF_PROBE_ROUTE": str(route),
                                             "TF_PROBE_CONF": str(self.dir / "none")}):
            return pr.step(1_000_000.0, prober=prober)

    def prober(self, log):
        return pr.Prober(pr.Pinger(lambda f: FakeSock(f, log),
                                   select_fn=lambda r, w, x, t: ([], [], [])))

    def test_vpn_alone_pings_no_gateway(self):
        log = []
        self.assertTrue(self.run_step(self.want("vpn\n"), self.prober(log)))
        text = (self.dir / "probe").read_text()
        self.assertNotIn("ping\tgateway", text)
        self.assertIn("ping\tvpn-endpoint\t192.0.2.1\t", text)

    def test_a_gone_want_resets_the_prober(self):
        log = []
        prober = self.prober(log)
        self.assertTrue(self.run_step(self.want("all\n"), prober))
        self.assertTrue(prober.counts.data)
        self.assertFalse(self.run_step(str(self.dir / "nowant"), prober))
        self.assertEqual(prober.counts.data, {})
        self.assertEqual(prober.pinger.socks, {})
        self.assertTrue(all(s.closed for s in log))
        self.assertFalse((self.dir / "probe").exists())


class LoopTests(Base):
    def test_a_failed_round_that_is_wanted_is_retried_within_the_second(self):
        script = self.dir / "wg"
        script.write_text("#!/bin/sh\nexit 1\n")
        script.chmod(0o755)
        prober = pr.Prober(pr.Pinger(lambda f: FakeSock(f, []),
                                     select_fn=lambda r, w, x, t: ([], [], [])))
        want = self.dir / "want"
        want.write_text("vpn\n")
        with self.env(str(want), self.make_sys(), str(script), str(self.dir / "probe")), \
                mock.patch("sys.stderr"):
            self.assertLessEqual(pr.run_round(prober), pr.ROUND_S)
            want.unlink()
            self.assertEqual(pr.run_round(prober), pr.IDLE_EVERY)


class FaultLogTests(unittest.TestCase):
    def test_a_repeating_fault_is_logged_once_a_minute(self):
        log = pr.FaultLog()
        self.assertTrue(log.fail("wg: exit 1", 100.0))
        self.assertFalse(log.fail("wg: exit 1", 101.0))
        self.assertFalse(log.fail("wg: exit 1", 159.0))
        self.assertTrue(log.fail("wg: exit 1", 160.0), "again after 60 s")
        self.assertTrue(log.fail("wg: exit 2", 161.0), "a new message at once")
        self.assertTrue(log.ok(), "the recovery once")
        self.assertFalse(log.ok())
        self.assertTrue(log.fail("wg: exit 2", 162.0), "a fault after recovery")

    def test_run_round_logs_a_failing_wg_once(self):
        d = tempfile.TemporaryDirectory(prefix="tf-probe-")
        self.addCleanup(d.cleanup)
        d = Path(d.name)
        script = d / "wg"
        script.write_text("#!/bin/sh\nexit 1\n")
        script.chmod(0o755)
        sys_net = d / "sys" / "wg0"
        sys_net.mkdir(parents=True)
        (sys_net / "flags").write_text("0x91\n")
        want = d / "want"
        want.write_text("vpn\n")
        prober = pr.Prober(pr.Pinger(lambda f: FakeSock(f, []),
                                     select_fn=lambda r, w, x, t: ([], [], [])))
        err = io.StringIO()
        with mock.patch.dict(os.environ, {"TF_PROBE_WANT": str(want), "TF_PROBE_SYS": str(d / "sys"),
                                          "TF_PROBE_WG": str(script), "TF_PROBE_OUT": str(d / "probe")}), \
                mock.patch("sys.stderr", err):
            for _ in range(3):
                pr.run_round(prober)
        self.assertEqual(len(err.getvalue().splitlines()), 1, err.getvalue())


class SlowRoundTests(unittest.TestCase):
    def make(self):
        log = []
        return pr.Prober(pr.Pinger(lambda f: FakeSock(f, log),
                                   select_fn=lambda r, w, x, t: ([], [], []))), log

    def test_a_round_with_no_time_left_is_not_counted(self):
        prober, _ = self.make()
        t = pr.Target("vpn-endpoint", "192.0.2.1", None)
        prober.round([t], time.monotonic() + 1)
        self.assertEqual(prober.counts.get(t), (1, 0, 0))
        # wg show and the route read used up the second: no loss is booked.
        lines = prober.round([t], time.monotonic() - 0.5)
        self.assertEqual(prober.counts.get(t), (1, 0, 0))
        self.assertEqual(lines, [("vpn-endpoint", "192.0.2.1", "-", 1, 0, 0)])
        # A target that is new in a skipped round starts at zero.
        u = pr.Target("vpn-dns", "10.8.0.1", None)
        lines = prober.round([t, u], time.monotonic() + 0.05)
        self.assertEqual(prober.counts.get(u), (0, 0, 0))
        prober.round([t, u], time.monotonic() + 1)
        self.assertEqual(prober.counts.get(u), (1, 0, 0))


class FileTests(unittest.TestCase):
    def test_file_is_executable(self):
        self.assertTrue(os.access(SCRIPT, os.X_OK))
        self.assertEqual(SCRIPT.read_text().splitlines()[0], "#!/usr/bin/python3 -I")


if __name__ == "__main__":
    unittest.main()
