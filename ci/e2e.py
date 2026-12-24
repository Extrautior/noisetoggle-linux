"""End-to-end test: real KWin and PipeWire, a Wine game and a virtual HS80 wheel."""
import glob, json, os, select, socket, subprocess, sys, tempfile, time, traceback
import dbus, evdev, numpy as np
from evdev import ecodes as e
from PIL import Image

RUN = os.environ["XDG_RUNTIME_DIR"]
OUT = "/artifacts"
PART = os.environ["PART"]
pictures = True
children = []
failures = 0


def start(name, *command, **env):
    log = open(f"{OUT}/{name}.log", "w")
    process = subprocess.Popen(command, stdout=log, stderr=log, env={**os.environ, **env})
    children.append(process)
    return process


def until(what, probe, seconds=30):
    end, value = time.time() + seconds, None
    while time.time() < end:
        try:
            value = probe()
            if value:
                return value
        except Exception as error:
            value = error
        time.sleep(0.3)
    for log in sorted(glob.glob(f"{OUT}/*.log")):
        print(f"--- {log}\n" + "".join(open(log, errors="replace").readlines()[-25:]))
    subprocess.run(["busctl", "--user", "list", "--no-pager"])
    raise SystemExit(f"FAIL  timed out: {what} (last: {value!r})")


def check(what, passed, detail=""):
    global failures
    failures += not passed
    print(f"{'ok  ' if passed else 'FAIL'}  {what} {detail}")


def mixer():
    """What NoiseToggle shows in its window."""
    with socket.socket(socket.AF_UNIX) as window:
        window.settimeout(10)
        window.connect(f"{RUN}/noisetoggle/window.sock")
        snapshot = json.loads(window.makefile().readline())
    return snapshot["state"] if snapshot["online"] else None


def levels():
    return {c["id"]: round(c["volume"], 3) for c in mixer()["channels"]}


def app(name):
    return next((s for s in mixer()["apps"] if s["serials"] and name in (s["identity"] + s["label"]).lower()), None)


def tone(hertz):
    """Loudness of one tone in what the headphones would play."""
    raw = subprocess.run(["timeout", "1.5", "parec", "-d", "headset.monitor", "--format=float32le", "--rate=48000", "--channels=1", "--latency-msec=30"], capture_output=True).stdout
    data = np.frombuffer(raw[: len(raw) // 4 * 4], dtype=np.float32)[-48000:]
    spectrum = np.abs(np.fft.rfft(data * np.hanning(len(data))))
    at = round(hertz * len(data) / 48000)
    return float(spectrum[at - 3 : at + 4].max()) / len(data)


def section(name, part=None):
    """Runs the function below it, in its part of the test only."""
    def run(body):
        global failures
        if part not in (None, PART):
            return
        try:
            body()
        except (Exception, SystemExit):
            failures += 1
            print(f"FAIL  {name} broke off")
            traceback.print_exc(file=sys.stdout)
    return run


bus = dbus.SessionBus()


def activate(pid):
    with tempfile.NamedTemporaryFile("w", suffix=".js", delete=False) as file:
        file.write("workspace.windowList().forEach(w => console.warn(`WINDOW ${w.pid} ${w.resourceClass} ${w.caption} normal=${w.normalWindow} active=${w.active}`));")
        file.write(f"workspace.windowList().forEach(w => {{ if (w.pid == {pid} && w.normalWindow) workspace.activeWindow = w; }});")
    os.chmod(file.name, 0o644)
    scripting = dbus.Interface(bus.get_object("org.kde.KWin", "/Scripting", introspect=False), "org.kde.kwin.Scripting")
    number = scripting.loadScript(file.name, f"test{time.time()}", signature="ss")
    dbus.Interface(bus.get_object("org.kde.KWin", f"/Scripting/Script{number}", introspect=False), "org.kde.kwin.Script").run()
    time.sleep(1)


def screenshot(name):
    """A picture of the desktop, or None where KWin cannot take one."""
    if not pictures:
        return None
    read, write = os.pipe()
    shot = dbus.Interface(bus.get_object("org.kde.KWin", "/org/kde/KWin/ScreenShot2", introspect=False), "org.kde.KWin.ScreenShot2")
    info = shot.CaptureWorkspace(dbus.Dictionary({}, signature="sv"), dbus.types.UnixFd(write), signature="a{sv}h")
    os.close(write)
    with os.fdopen(read, "rb") as pipe:
        raw = pipe.read()
    image = Image.frombuffer("RGBA", (int(info["width"]), int(info["height"])), raw, "raw", "RGBA" if int(info["format"]) in (16, 17, 18) else "BGRA", int(info["stride"]), 1).convert("RGB")
    image.save(f"{OUT}/{name}.png")
    return image


def check_popup(what, name, shown=True):
    image = screenshot(name)
    if image is None:
        print(f"skip  {what} (no pictures)")
        return
    pixel = image.getpixel((1920 - 24 - 186, 1080 - 24 - 110))
    check(what, shown == (max(abs(a - b) for a, b in zip(pixel, (0x17, 0x18, 0x1B))) < 14), str(pixel))


def menu(item):
    """The tray menu of the program, as the panel sees it."""
    name = next(n for n in bus.list_names() if n.startswith("org.kde.StatusNotifierItem"))
    interface = dbus.Interface(bus.get_object(name, "/MenuBar"), "com.canonical.dbusmenu")
    def walk(node, path=()):
        number, properties, sub = node
        here = path + (str(properties.get("label", "")),)
        yield here, number
        for child in sub:
            yield from walk(child, here)
    entries = list(walk(interface.GetLayout(0, -1, dbus.Array([], signature="s"))[1]))
    if item is None:
        return [" / ".join(filter(None, p)) for p, _ in entries if any(p)]
    number = next(n for p, n in entries if len(p) >= len(item) and all(w in l for w, l in zip(item, p[1:])) and len(p) == len(item) + 1)
    interface.Event(number, "clicked", dbus.String("", variant_level=1), dbus.UInt32(0))
    time.sleep(1.5)


# --- the desktop and audio system -------------------------------------------
def desktop(log):
    process = start(log, "kwin_wayland", "--virtual", "--width", "1920", "--height", "1080", "--xwayland", "--no-lockscreen",
                    "--socket", "wayland-t", f"sh -c 'env > {RUN}/session-env'", KWIN_SCREENSHOT_NO_PERMISSION_CHECKS="1", QT_FORCE_STDERR_LOGGING="1",
                    QT_LOGGING_RULES="kwin_scripting.debug=true;js.debug=true")
    until("KWin", lambda: os.path.exists(f"{RUN}/wayland-t") and bus.name_has_owner("org.kde.KWin"))
    time.sleep(2)
    return process


kwin_log = f"{OUT}/kwin.log"
kwin = desktop("kwin")
try:
    screenshot("empty-desktop")
    print("ok    KWin takes pictures")
except Exception as error:
    pictures = False
    time.sleep(3)
    print(f"note  KWin cannot take pictures here, and NoiseToggle is not running yet: {error}")
    print(f"note  KWin exit code after that: {kwin.poll()}")
    if kwin.poll() is not None:
        subprocess.run("rm -f " + RUN + "/wayland-t*", shell=True)
        kwin_log = f"{OUT}/kwin-again.log"
        kwin = desktop("kwin-again")
os.environ["WAYLAND_DISPLAY"] = "wayland-t"
for line in until("XWayland", lambda: [l for l in open(f"{RUN}/session-env").read().splitlines() if l.startswith("DISPLAY=")] and open(f"{RUN}/session-env").read()).splitlines():
    if line.startswith(("DISPLAY=", "XAUTHORITY=")):
        os.environ.update([line.split("=", 1)])
subprocess.run("env | grep -E 'DISPLAY|XAUTH'; ls -l /tmp/.X11-unix; xdpyinfo | head -5", shell=True)
start("pipewire", "pipewire")
until("the PipeWire server", lambda: subprocess.run(["pw-cli", "info", "0"], capture_output=True, timeout=5).returncode == 0)
start("wireplumber", "wireplumber")
pulse = start("pipewire-pulse", "pipewire-pulse")
until("PipeWire", lambda: subprocess.run(["pactl", "info"], capture_output=True).returncode == 0)
subprocess.check_call(["pactl", "load-module", "module-null-sink", "sink_name=headset"])
subprocess.check_call(["pactl", "set-default-sink", "headset"])

# --- the wheel: same name, ids and keys as the headset's media-key interface --
wheel = evdev.UInput({e.EV_KEY: [e.KEY_VOLUMEUP, e.KEY_VOLUMEDOWN, e.KEY_MUTE, e.KEY_PLAYPAUSE]},
                     name="Corsair CORSAIR HS80 MAX WIRELESS Gaming Headset Consumer Control", vendor=0x1B1C, product=0x2A0F)
time.sleep(1)
subprocess.run("sudo chmod 666 /dev/input/event*", shell=True)
named = [p for p in glob.glob("/sys/class/input/event*") if "HS80" in open(p + "/device/name").read()]
bystander = evdev.InputDevice("/dev/input/" + os.path.basename(named[0]))


def turn(ticks, key=None):
    key = key or (e.KEY_VOLUMEUP if ticks > 0 else e.KEY_VOLUMEDOWN)
    for _ in range(abs(ticks)):
        for value in (1, 0):
            wheel.write(e.EV_KEY, key, value)
            wheel.syn()
        time.sleep(0.03)
    time.sleep(0.8)


def heard(device, key):
    found = False
    while select.select([device], [], [], 0.3)[0]:
        found |= any(event.type == e.EV_KEY and event.code == key for event in device.read())
    return found


# --- NoiseToggle, started as at login -----------------------------------------
start("noisetoggle", "noisetoggle", "--background")
time.sleep(5)
start("watcher", "python", "/src/ci/watcher.py")
subprocess.run("sudo chmod 666 /dev/input/event*", shell=True)
passed_on = until("pass-through device", lambda: next((d for d in map(evdev.InputDevice, evdev.list_devices()) if d.name == "NoiseToggle media keys"), None))
until("NoiseToggle to see the sound system", mixer)

# --- a Windows game and a music player ---------------------------------------
subprocess.check_call(["x86_64-w64-mingw32-gcc", "/src/ci/fakegame.c", "-o", "/tmp/FakeGame.exe", "-mwindows", "-lwinmm", "-lgdi32"])
music = start("mpv", "mpv", "--force-window", "--loop-file=inf", "--volume=60", "--ao=pipewire", "--vo=wlshm", "av://lavfi:sine=frequency=1000")
until("mpv", lambda: app("mpv") and app("mpv")["active"], 40)
# As Proton does by default, through XWayland.
start("wine", "env", "-u", "WAYLAND_DISPLAY", "wine", "/tmp/FakeGame.exe", WINEDEBUG="fixme-all", WINEDLLOVERRIDES="mscoree,mshtml=")
until("the game", lambda: app("fakegame") and app("fakegame")["active"], 180)
time.sleep(4)
check("the game lands in Game without setup", app("fakegame")["channel_id"] == "game")
check("the player lands in Music", app("mpv")["channel_id"] == "music")
game = int(subprocess.check_output(["pgrep", "-f", "FakeGame.exe"], text=True).split()[-1])


def game_window():
    activate(game)
    return "Fake Game" in open(kwin_log, errors="replace").read()


until("the game's window", game_window)


def streams(when):
    """Every playing stream and what it is connected to, for the log."""
    dump = json.loads(subprocess.check_output(["pw-dump"]))
    names = {o["id"]: o["info"]["props"].get("node.name") for o in dump if o["type"].endswith(":Node")}
    for o in dump:
        props = (o.get("info") or {}).get("props") or {}
        if props.get("media.class") == "Stream/Output/Audio":
            to = {names.get(l["info"]["input-node-id"]) for l in dump if l["type"].endswith(":Link") and l["info"]["output-node-id"] == o["id"]}
            print(f"note  {when}: {props.get('node.name')} pid {props.get('application.process.id')} {o['info']['state']} serial {props.get('object.serial')} -> {to}")


print(f"note  the game is process {game}")
streams("before the first turn")


@section("focused game", "focus")
def _():
    until("the game to be heard", lambda: tone(440) > 0.001)
    heard(bystander, 0)
    before, loud = levels(), (tone(440), tone(1000))
    streams("after listening")
    print("note  NoiseToggle says:", app("fakegame"))
    turn(-10)
    streams("after the turn")
    after, quiet = levels(), (tone(440), tone(1000))
    turn(1); turn(-1)
    check_popup("the popup shows above the fullscreen game", "popup-over-fullscreen-game")
    check("game focused: 10 clicks down lower Game by 20%", abs(before["game"] - after["game"] - 0.2) < 0.011, f'{before["game"]} -> {after["game"]}')
    check("...and nothing else moved", {k: v for k, v in before.items() if k != "game"} == {k: v for k, v in after.items() if k != "game"})
    check("the game is audibly quieter", quiet[0] < loud[0] * 0.6, f"{loud[0]:.5f} -> {quiet[0]:.5f}")
    check("the music is not", abs(quiet[1] - loud[1]) < loud[1] * 0.15, f"{loud[1]:.5f} -> {quiet[1]:.5f}")
    check("the system volume keys never reached the desktop", not heard(bystander, e.KEY_VOLUMEDOWN))
    time.sleep(2.5)
    check_popup("the popup goes away", "popup-gone", shown=False)


@section("media keys", "focus")
def _():
    heard(passed_on, 0)
    turn(1, e.KEY_PLAYPAUSE)
    check("play/pause still works", heard(passed_on, e.KEY_PLAYPAUSE))


@section("focused player", "focus")
def _():
    activate(music.pid)
    before = levels()
    turn(-5)
    after = levels()
    check("player focused: the wheel moves Music", abs(before["music"] - after["music"] - 0.1) < 0.011 and before["game"] == after["game"], f"{before} -> {after}")


@section("choosing by hand", "focus")
def _():
    time.sleep(2.5)
    activate(game)
    turn(1); turn(-1)  # choosing by hand starts at the channel used last
    before = levels()
    turn(1, e.KEY_MUTE)
    turn(1)
    turn(1, e.KEY_MUTE)
    turn(-3)
    after = levels()
    check("pressing chooses another channel by hand", before["game"] == after["game"] and abs(before["music"] - after["music"] - 0.06) < 0.011, f"{before} -> {after}")


# --- the tray menu -----------------------------------------------------------
@section("tray menu", "menu")
def _():
    print("tray menu:\n  " + "\n  ".join(menu(None)))
    menu(("mpv", "Browser"))
    until("the move", lambda: app("mpv")["channel_id"] == "browser", 10)
    check("an app can be put in a channel from the tray", True)
    time.sleep(2.5)
    activate(music.pid)
    before = levels()
    turn(-5)
    after = levels()
    check("...and the wheel follows it there", abs(before["browser"] - after["browser"] - 0.1) < 0.011 and before["music"] == after["music"], f"{before} -> {after}")


@section("app only", "menu")
def _():
    menu(("Change only that app",))
    time.sleep(2.5)
    activate(game)
    before, volume = levels(), app("fakegame")["volume"]
    turn(-10)
    after, now = levels(), app("fakegame")["volume"]
    screenshot("popup-app-only")
    check("app-only mode lowers just the game", before == after and abs(volume - now - 0.2) < 0.03, f"{volume} -> {now}")


@section("window", "menu")
def _():
    window = start("window", "noisetoggle")
    until("the window", lambda: activate(window.pid) or f"WINDOW {window.pid} " in open(kwin_log, errors="replace").read(), 20)
    time.sleep(2)
    screenshot("window")
    check("starting it again opens the window", window.poll() is None)
    window.terminate()


check("KWin ran all the way through", kwin.poll() is None)


# --- restarts ----------------------------------------------------------------
@section("restarts", "restarts")
def _():
    pulse.terminate()
    pulse.wait()
    until("the sound system to be gone", lambda: mixer() is None)
    heard(passed_on, 0)
    turn(1)
    check("with the sound system gone the wheel goes back to the desktop", heard(passed_on, e.KEY_VOLUMEUP))
    start("pipewire-pulse2", "pipewire-pulse")
    # The player talks to PipeWire itself, so it kept playing.
    until("the player again", lambda: app("mpv") and app("mpv")["active"])
    activate(music.pid)
    volume = levels()["music"]
    turn(-5)
    now = levels()["music"]
    check("it reconnects by itself", now < volume, f"{volume} -> {now}")
    check("a second copy refuses to start", "already running" in subprocess.run(["noisetoggle", "--background"], capture_output=True, text=True, timeout=10).stdout)
    usage = subprocess.check_output(["ps", "-C", "noisetoggle", "-o", "cputimes=,etimes=,rss="], text=True).split()
    print(f"cpu seconds {usage[0]} of {usage[1]}, memory {int(usage[2]) // 1024} MB")


@section("desktop restart", "restarts")
def _():
    kwin.kill()
    kwin.wait()
    time.sleep(2)
    subprocess.run("rm -f " + RUN + "/wayland-t*", shell=True)
    desktop("kwin2")
    time.sleep(4)
    turn(1)
    check_popup("the popup returns after a desktop restart", "popup-after-desktop-restart")

for child in reversed(children):
    child.terminate()
print("--- noisetoggle.log\n" + open(f"{OUT}/noisetoggle.log").read())
print(f"\n{failures} failed")
sys.exit(bool(failures))
