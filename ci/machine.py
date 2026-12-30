"""Starts the machines `machine/build.sh` made in QEMU and uses them: python3 ci/machine.py FOLDER

FOLDER holds roaster.efi and todo.efi. Needs KVM, OVMF and mtools."""
import json, os, socket, subprocess, sys, tempfile, time

OUT = os.path.abspath(sys.argv[1])
SIZE = 1280, 800
FAILED = []


class Machine:
    def __init__(self, name, args, memory=256):
        self.name, sock = name, tempfile.mktemp(suffix=".qmp")
        self.began = time.time()
        self.qemu = subprocess.Popen(["qemu-system-x86_64", "-enable-kvm", "-cpu", "host", "-m", str(memory), "-display", "none", "-no-reboot", "-qmp", f"unix:{sock},server,nowait", "-serial", f"file:{OUT}/{name}.log", *args])
        wire = socket.socket(socket.AF_UNIX)
        while True:
            try:
                wire.connect(sock)
                break
            except OSError:
                time.sleep(0.005)
        self.wire = wire.makefile("rw")
        self.wire.readline()
        self.say("qmp_capabilities")

    def say(self, what, **arguments):
        self.wire.write(json.dumps({"execute": what, "arguments": arguments}) + "\n")
        self.wire.flush()
        for line in self.wire:
            answer = json.loads(line)
            if "return" in answer:
                return answer["return"]
            if "error" in answer:
                raise RuntimeError(answer["error"])
        raise EOFError("the machine is off")

    def picture(self, name):
        self.say("screendump", filename=f"{OUT}/{self.name}-{name}.png", format="png")

    def pixels(self):
        path = f"{OUT}/now.ppm"
        self.say("screendump", filename=path)
        data = open(path, "rb").read()
        _, size, _, body = data.split(b"\n", 3)
        return tuple(map(int, size.split())), body

    def at(self, x, y):
        (w, _), body = self.pixels()
        return tuple(body[(y * w + x) * 3 :][:3])

    def ready(self, ground, limit=60):
        """Seconds from power-on until the program's own background is on the screen."""
        while time.time() - self.began < limit:
            if self.pixels()[1].count(bytes(ground)) > 60000:
                return round(time.time() - self.began, 2)
            time.sleep(0.05)

    def input(self, kind, **data):
        self.say("input-send-event", events=[{"type": kind, "data": data}])

    def move(self, x, y):
        for axis, value, size in ("x", x, SIZE[0]), ("y", y, SIZE[1]):
            self.input("abs", axis=axis, value=round(value * 32767 / size))
        time.sleep(0.02)

    def button(self, down):
        self.input("btn", button="left", down=down)
        time.sleep(0.05)

    def drag(self, x, y, to_x, to_y):
        self.move(x, y)
        self.button(True)
        for i in range(1, 11):
            self.move(x + (to_x - x) * i / 10, y + (to_y - y) * i / 10)
        self.button(False)
        time.sleep(0.3)

    def keys(self, *names):
        self.say("send-key", keys=[{"type": "qcode", "data": n} for n in names])
        time.sleep(0.2)

    def off(self):
        try:
            self.say("quit")
        except (EOFError, OSError):
            pass
        self.qemu.wait()


def check(what, ok):
    print("ok    " if ok else "FAILED", what)
    if not ok:
        FAILED.append(what)


def kernel(program):
    return ["-kernel", f"{OUT}/{program}.efi", "-vga", "none", "-device", f"virtio-gpu-pci,xres={SIZE[0]},yres={SIZE[1]}", "-device", "virtio-tablet-pci", "-device", "virtio-keyboard-pci"]


def firmware(part):
    """Ubuntu's and Fedora's places for it."""
    return next(p for p in (f"/usr/share/OVMF/OVMF_{part}_4M.fd", f"/usr/share/edk2/ovmf/OVMF_{part}.fd") if os.path.exists(p))


def stick(program):
    """The program as a USB stick would hold it, UEFI firmware, and USB input behind a hub."""
    image, variables = f"{OUT}/stick.img", f"{OUT}/variables.fd"
    subprocess.run(f"rm -f {image} && truncate -s 34M {image} && mformat -i {image} -F :: && mmd -i {image} ::EFI ::EFI/BOOT && mcopy -i {image} {OUT}/{program}.efi ::EFI/BOOT/BOOTX64.EFI && cp {firmware('VARS')} {variables}", shell=True, check=True)
    return ["-drive", f"if=pflash,format=raw,readonly=on,file={firmware('CODE')}", "-drive", f"if=pflash,format=raw,file={variables}", "-device", "qemu-xhci,id=usb", "-drive", f"if=none,id=stick,format=raw,file={image}", "-device", "usb-storage,bus=usb.0,port=1,drive=stick", "-device", "usb-hub,bus=usb.0,port=2", "-device", "usb-tablet,bus=usb.0,port=2.1", "-device", "usb-kbd,bus=usb.0,port=2.2", "-vga", "std"]


ROASTER, WHITE = (0x15, 0x11, 0x0E), (255, 255, 255)
KNOB, LEFT = (1209, 598), (1080, 598)


def roast(m):
    """Drag the gas slider's knob, then nudge it with the keyboard."""
    time.sleep(1)
    m.picture("1")
    before = m.at(*KNOB)
    m.drag(*KNOB, *LEFT)
    m.move(600, 300)
    time.sleep(0.3)
    moved = before == WHITE and m.at(*KNOB) != WHITE and m.at(*LEFT) == WHITE
    check(f"{m.name}: the mouse moves the gas", moved)
    m.keys("tab")
    for _ in range(12):
        m.keys("right")
    check(f"{m.name}: the keyboard moves it on", moved and m.at(*LEFT) != WHITE)
    m.picture("2")


times = []
for i in range(5):
    m = Machine("start", kernel("roaster"))
    times.append(m.ready(ROASTER))
    m.off()
check(f"the panel is up, seconds after power-on: {times}", None not in times)

m = Machine("kernel", kernel("roaster"))
m.ready(ROASTER)
roast(m)
m.off()

m = Machine("stick", stick("roaster"))
seconds = m.ready(ROASTER)
check(f"stick: the panel is up under UEFI, {seconds} s after power-on", seconds is not None)
roast(m)
m.off()

m = Machine("small", kernel("roaster"), memory=48)
check("the panel is up with 48 MB of memory", m.ready(ROASTER, 15) is not None)
m.off()

m = Machine("todo", kernel("todo"))
m.ready((0xF5, 0xF6, 0xF8), 5)
time.sleep(1)
before = m.pixels()
m.move(1225, 38)
m.button(True)
m.button(False)
time.sleep(0.5)
m.picture("1")
after = m.pixels()
check("todo: a second window opens over the first", sum(a != b for a, b in zip(before[1][::97], after[1][::97])) > 100)
try:
    m.keys("ctrl", "alt", "backspace")
except EOFError:
    pass
try:
    m.qemu.wait(8)
    check("todo: closing the program switches the machine off", True)
except subprocess.TimeoutExpired:
    check("todo: closing the program switches the machine off", False)
    m.off()

for name in "now.ppm", "stick.img", "variables.fd":
    if os.path.exists(f"{OUT}/{name}"):
        os.remove(f"{OUT}/{name}")
sys.exit(1 if FAILED else 0)
