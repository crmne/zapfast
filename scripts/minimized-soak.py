#!/usr/bin/env python3
"""Minimized-window soak harness (Phase 11/12 methodology).

Launches the demo binary in an isolated HOME/XDG tree, minimizes its
window via KWin scripting over D-Bus, samples RSS/PSS/private-dirty/CPU
from /proc for a fixed duration, restores the window, and records the
child's exact exit status (clean exit / signal / harness error).
stdout/stderr of the child go to files next to the log — never discarded.

Usage: scripts/minimized-soak.py [seconds] [binary]
  seconds  minimized duration to sample (default 600)
  binary   demo binary (default ./target/debug/whatsappRust; build with
           `cargo build --features demo` first — release also works)

Requires a running KWin session (Wayland) and python3-dbus. Samples and
the result line are printed live and appended to soak2.log in the
isolated run directory.
"""
import os, pathlib, subprocess, sys, time

import dbus

SECONDS = int(sys.argv[1]) if len(sys.argv) > 1 else 600
BINARY = sys.argv[2] if len(sys.argv) > 2 else "./target/debug/whatsappRust"
B = pathlib.Path.home() / ".cache/whatsappRust-baseline/run-audit"
B.mkdir(parents=True, exist_ok=True)
env = dict(os.environ)
env.update(HOME=str(B / "home"), XDG_CONFIG_HOME=str(B / "xdg-config"),
           XDG_DATA_HOME=str(B / "xdg-data"), XDG_CACHE_HOME=str(B / "xdg-cache"),
           XDG_STATE_HOME=str(B / "xdg-state"))
CLK = os.sysconf("SC_CLK_TCK")
LOG = B / "soak2.log"
ERR = B / "soak2-stderr.log"


def sample(pid):
    smaps = {}
    for line in pathlib.Path(f"/proc/{pid}/smaps_rollup").read_text().splitlines():
        p = line.split()
        if len(p) >= 2 and p[0] in ("Rss:", "Pss:", "Private_Dirty:"):
            smaps[p[0].rstrip(":")] = int(p[1])
    f = pathlib.Path(f"/proc/{pid}/stat").read_text().split()
    mem_available = 0
    for line in pathlib.Path("/proc/meminfo").read_text().splitlines():
        if line.startswith("MemAvailable:"):
            mem_available = int(line.split()[1])
    return {
        **smaps,
        "cpu_s": round((int(f[13]) + int(f[14])) / CLK, 3),
        "mem_available_kb": mem_available,
    }


def kwin(text, tag):
    f = B / f"kwin-{tag}.js"
    f.write_text(text)
    bus = dbus.SessionBus()
    iface = dbus.Interface(bus.get_object("org.kde.KWin", "/Scripting"), "org.kde.kwin.Scripting")
    sid = iface.loadScript(str(f))
    iface.start()
    return sid


err_f = open(ERR, "w")
app = subprocess.Popen([BINARY, "--demo", "--demo-trim-minutes", "0"],
                       env=env, stdout=subprocess.DEVNULL, stderr=err_f)
with open(LOG, "a") as log:
    def note(msg):
        print(msg, flush=True)
        log.write(msg + "\n")
        log.flush()

    note(f"start pid={app.pid} binary={BINARY}")
    time.sleep(6)
    try:
        note(f"visible: {sample(app.pid)}")
        kwin('var cs=workspace.windowList(); for (var i=0;i<cs.length;i++){ if (cs[i].caption.indexOf("whatsappRust")>=0){ cs[i].minimized=true; } }', "soak-min")
        note("minimized at t=0")
        t0 = time.monotonic()
        died = None
        while time.monotonic() - t0 < SECONDS:
            time.sleep(30)
            rc = app.poll()
            if rc is not None:
                died = rc
                break
            note(f"minimized t={time.monotonic() - t0:.0f}s: {sample(app.pid)}")
        if died is None:
            kwin('var cs=workspace.windowList(); for (var i=0;i<cs.length;i++){ if (cs[i].caption.indexOf("whatsappRust")>=0){ cs[i].minimized=false; } }', "soak-restore")
            time.sleep(3)
            rc = app.poll()
            note(f"restored: {sample(app.pid) if rc is None else 'exited'}")
            if rc is None:
                app.terminate()
                try:
                    died = app.wait(timeout=15)
                except Exception:
                    app.kill()
                    died = app.wait()
            else:
                died = rc
        kind = "clean-exit" if died == 0 else (f"signal:{-died}" if died < 0 else f"exit:{died}")
        note(f"RESULT duration_s={time.monotonic() - t0:.0f} exit={died} kind={kind}")
    except Exception as e:
        note(f"HARNESS-ERROR {e!r}")
        try:
            app.terminate()
        except Exception:
            pass
print("soak done")
