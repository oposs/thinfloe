#!/usr/bin/env python3
"""Offline tests for thinfloe-probe, the root service behind the menu's VPN readings.

The script has no .py extension, so it is loaded through importlib like
thinfloe-network. wg is a fake script that records its calls; /sys/class/net is
a directory built here.
"""

import importlib.machinery
import importlib.util
import os
import stat
import sys
import tempfile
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
            "wg\tup\t51820\t1\t2\t3\t4\n".replace("51820", str(0xCA6C)) +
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
        with self.env(self.want("vpn\n"), self.make_sys(), str(script), str(out)):
            with self.assertRaises(Exception):
                pr.step(1_000_000.0)
        self.assertFalse(out.exists())


class FileTests(unittest.TestCase):
    def test_file_is_executable(self):
        self.assertTrue(os.access(SCRIPT, os.X_OK))
        self.assertEqual(SCRIPT.read_text().splitlines()[0], "#!/usr/bin/python3 -I")


if __name__ == "__main__":
    unittest.main()
