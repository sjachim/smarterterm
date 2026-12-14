#!/usr/bin/env python3
"""Synthetic keyboard and mouse for GUI tests, through the X server's XTest extension.

It acts on the display named by DISPLAY, which must be a private one (Xvfb): never run it
against the real desktop. No dependencies beyond libX11 and libXtst.

usage: xtest.py COMMAND [ARGS] [COMMAND [ARGS]] ...

  type TEXT           type printable ASCII text
  key CHORD           press a key with modifiers: Return, ctrl+shift+t, alt+shift+plus, ctrl+Tab
                      (key names are X keysym names, or the single character)
  move X Y            move the pointer
  click X Y [BUTTON]  move and click (button 1 by default; 3 is the secondary button)
  clicks X Y N        N clicks of button 1 (2 selects a word, 3 a line)
  down BUTTON / up BUTTON
  drag X1 Y1 X2 Y2    press button 1, move in steps, release
  hold KEY / release KEY   press a key down, or let it go: a modifier held over other commands
                      (hold Alt_L drag 10 10 90 60 release Alt_L)
  focus X Y           give the keyboard to the window at that place, as a window manager would on
                      a click there (a private display has none, and a window that asked for the
                      keyboard keeps it wherever the pointer goes)
  mark                take a picture of the screen, for the next settle to compare with
  settle [SECONDS]    wait for much of the screen to differ from the last mark (when there is
                      one) and then to stay much the same for a moment: a window, page or dialog
                      has opened or closed and been drawn. A blinking cursor does not count.
                      Gives up after SECONDS (10 by default), saying so, and carries on.
  sleep SECONDS
"""
import ctypes
import ctypes.util
import sys
import time

x11 = ctypes.CDLL(ctypes.util.find_library("X11") or "libX11.so.6")
xtst = ctypes.CDLL(ctypes.util.find_library("Xtst") or "libXtst.so.6")
x11.XOpenDisplay.restype = ctypes.c_void_p
x11.XOpenDisplay.argtypes = [ctypes.c_char_p]
x11.XFlush.argtypes = [ctypes.c_void_p]
x11.XDefaultRootWindow.restype = ctypes.c_ulong
x11.XDefaultRootWindow.argtypes = [ctypes.c_void_p]
x11.XQueryPointer.argtypes = [ctypes.c_void_p, ctypes.c_ulong] + [ctypes.c_void_p] * 7
x11.XSetInputFocus.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_int, ctypes.c_ulong]
x11.XStringToKeysym.restype = ctypes.c_ulong
x11.XStringToKeysym.argtypes = [ctypes.c_char_p]
x11.XKeysymToKeycode.restype = ctypes.c_ubyte
x11.XKeysymToKeycode.argtypes = [ctypes.c_void_p, ctypes.c_ulong]
x11.XkbKeycodeToKeysym.restype = ctypes.c_ulong
x11.XkbKeycodeToKeysym.argtypes = [ctypes.c_void_p, ctypes.c_ubyte, ctypes.c_uint, ctypes.c_uint]
x11.XGetImage.restype = ctypes.c_void_p
x11.XGetImage.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_int, ctypes.c_int, ctypes.c_uint, ctypes.c_uint, ctypes.c_ulong, ctypes.c_int]
x11.XDestroyImage.argtypes = [ctypes.c_void_p]
x11.XDisplayWidth.argtypes = x11.XDisplayHeight.argtypes = [ctypes.c_void_p, ctypes.c_int]
xtst.XTestFakeMotionEvent.argtypes = [ctypes.c_void_p, ctypes.c_int, ctypes.c_int, ctypes.c_int, ctypes.c_ulong]
xtst.XTestFakeKeyEvent.argtypes = [ctypes.c_void_p, ctypes.c_uint, ctypes.c_int, ctypes.c_ulong]
xtst.XTestFakeButtonEvent.argtypes = [ctypes.c_void_p, ctypes.c_uint, ctypes.c_int, ctypes.c_ulong]

display = x11.XOpenDisplay(None)
if not display:
    sys.exit("xtest.py: cannot open the display in DISPLAY")

MODIFIERS = {"ctrl": "Control_L", "control": "Control_L", "shift": "Shift_L", "alt": "Alt_L", "super": "Super_L"}
# Names people write for keys, where they differ from the keysym names.
ALIASES = {
    "enter": "Return", "esc": "Escape", "tab": "Tab", "space": "space", "backspace": "BackSpace",
    "plus": "plus", "minus": "minus", "comma": "comma", "period": "period", "slash": "slash",
    "pgup": "Page_Up", "pgdn": "Page_Down", "up": "Up", "down": "Down", "left": "Left", "right": "Right",
    "home": "Home", "end": "End", "delete": "Delete", "insert": "Insert",
}


def flush(pause=0.02):
    x11.XFlush(display)
    time.sleep(pause)


def keysym_of(name):
    """The keysym for a key name or a single character."""
    if len(name) == 1:
        return ord(name)  # Latin-1 keysyms are the code points
    name = ALIASES.get(name.lower(), name)
    keysym = x11.XStringToKeysym(name.encode())
    if not keysym:
        sys.exit(f"xtest.py: no key named {name!r}")
    return keysym


def keycode_of(keysym):
    """The key that produces a keysym, and whether Shift must be held for it."""
    keycode = x11.XKeysymToKeycode(display, keysym)
    if not keycode:
        sys.exit(f"xtest.py: the keyboard has no key for keysym {keysym:#x}")
    shifted = x11.XkbKeycodeToKeysym(display, keycode, 0, 0) != keysym and x11.XkbKeycodeToKeysym(display, keycode, 0, 1) == keysym
    return keycode, shifted


def press(keycode, down):
    xtst.XTestFakeKeyEvent(display, keycode, 1 if down else 0, 0)
    flush()


def key(chord):
    *modifiers, name = chord.split("+") if chord != "+" else [chord]
    keycode, shifted = keycode_of(keysym_of(name))
    held = [keycode_of(keysym_of(MODIFIERS[m.lower()]))[0] for m in modifiers]
    # A chord names the key itself ("ctrl+shift+period"); Shift is added only when typing a
    # character that needs it and no modifier was asked for.
    if shifted and not modifiers:
        held.append(keycode_of(keysym_of("Shift_L"))[0])
    for code in held:
        press(code, True)
    press(keycode, True)
    press(keycode, False)
    for code in reversed(held):
        press(code, False)


def type_text(text):
    for char in text:
        if char == "\n":
            key("Return")
        elif char == "\t":
            key("Tab")
        else:
            key(char)


def move(x, y):
    xtst.XTestFakeMotionEvent(display, -1, int(x), int(y), 0)
    flush()


def focus(x, y):
    """Give the keyboard to the top-level window under a point."""
    move(x, y)
    root = x11.XDefaultRootWindow(display)
    root_ret, child = ctypes.c_ulong(), ctypes.c_ulong()
    ints = [ctypes.c_int() for _ in range(4)]
    mask = ctypes.c_uint()
    x11.XQueryPointer(display, root, ctypes.byref(root_ret), ctypes.byref(child), *[ctypes.byref(i) for i in ints], ctypes.byref(mask))
    if not child.value:
        sys.exit(f"xtest.py: no window at {x},{y}")
    x11.XSetInputFocus(display, child, 2, 0)  # RevertToParent, CurrentTime
    flush()


def button(number, down):
    xtst.XTestFakeButtonEvent(display, int(number), 1 if down else 0, 0)
    flush(0.03)


class XImage(ctypes.Structure):
    """The start of Xlib's XImage, as far as the size of its rows."""
    _fields_ = [("width", ctypes.c_int), ("height", ctypes.c_int), ("xoffset", ctypes.c_int), ("format", ctypes.c_int),
                ("data", ctypes.c_void_p), ("byte_order", ctypes.c_int), ("bitmap_unit", ctypes.c_int),
                ("bitmap_bit_order", ctypes.c_int), ("bitmap_pad", ctypes.c_int), ("depth", ctypes.c_int),
                ("bytes_per_line", ctypes.c_int)]


def picture():
    """The whole screen's pixels, and the length of a row of them in bytes."""
    root = x11.XDefaultRootWindow(display)
    width, height = x11.XDisplayWidth(display, 0), x11.XDisplayHeight(display, 0)
    image = x11.XGetImage(display, root, 0, 0, width, height, 0xFFFFFFFF, 2)  # AllPlanes, ZPixmap
    if not image:
        return b"", 1
    header = XImage.from_address(image)
    pixels = ctypes.string_at(header.data, header.bytes_per_line * header.height)
    row = header.bytes_per_line
    x11.XDestroyImage(image)
    return pixels, row


def rows_changed(before, after):
    """How many rows of pixels differ between two pictures."""
    (a, row), (b, _) = before, after
    if len(a) != len(b):
        return 1 << 30
    return sum(a[i:i + row] != b[i:i + row] for i in range(0, len(a), row))


# A blinking cursor or a row lit up under the pointer changes fewer rows than NOISE; a dialog,
# a page or a popover that opens or closes changes more than OPENED.
NOISE, OPENED = 40, 80


def settle(marked, timeout):
    """Wait for the screen to change much from MARKED (if given), then for 0.5 s without more
    than a little changing."""
    deadline = time.monotonic() + timeout
    now = picture()
    if marked is not None:
        while rows_changed(marked, now) < OPENED and time.monotonic() < deadline:
            time.sleep(0.1)
            now = picture()
        if rows_changed(marked, now) < OPENED:
            print(f"xtest.py: nothing opened or closed in {timeout} s", file=sys.stderr)
            return
    still_since = time.monotonic()
    while time.monotonic() < deadline:
        time.sleep(0.1)
        then, now = now, picture()
        if rows_changed(then, now) >= NOISE:
            still_since = time.monotonic()
        elif time.monotonic() - still_since >= 0.5:
            return
    print(f"xtest.py: the screen did not settle in {timeout} s", file=sys.stderr)


def main(args):
    marked = None
    args = list(args)
    take = lambda: args.pop(0)  # noqa: E731
    while args:
        command = take()
        if command == "type":
            type_text(take())
        elif command == "key":
            key(take())
        elif command == "move":
            move(take(), take())
        elif command == "click":
            move(take(), take())
            number = take() if args and args[0].isdigit() else 1
            button(number, True)
            button(number, False)
        elif command == "clicks":
            move(take(), take())
            for _ in range(int(take())):
                button(1, True)
                button(1, False)
                time.sleep(0.05)
        elif command == "down":
            button(take(), True)
        elif command == "up":
            button(take(), False)
        elif command == "drag":
            x1, y1, x2, y2 = (int(take()) for _ in range(4))
            move(x1, y1)
            button(1, True)
            for step in range(1, 11):
                move(x1 + (x2 - x1) * step / 10, y1 + (y2 - y1) * step / 10)
            button(1, False)
        elif command == "focus":
            focus(take(), take())
        elif command in ("hold", "release"):
            keycode, _ = keycode_of(keysym_of(take()))
            press(keycode, command == "hold")
        elif command == "mark":
            marked = picture()
        elif command == "settle":
            settle(marked, float(take()) if args and args[0].replace(".", "", 1).isdigit() else 10.0)
            marked = None
        elif command == "sleep":
            time.sleep(float(take()))
        else:
            sys.exit(f"xtest.py: unknown command {command!r}\n{__doc__}")


if __name__ == "__main__":
    if len(sys.argv) < 2 or sys.argv[1] in ("-h", "--help"):
        sys.exit(__doc__)
    main(sys.argv[1:])
