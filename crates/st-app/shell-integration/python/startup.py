# smarterterm's integration for the Python prompt, loaded through PYTHONSTARTUP.
#
# It tells the terminal where prompts and output start and whether a statement raised (OSC 133,
# as the shell scripts do), and shows values that have a picture of themselves as that picture:
# images and plots inline, formulas typeset. The user's own start-up file runs first.

import os as _st_os

_st_original = _st_os.environ.pop("SMARTERTERM_PYTHONSTARTUP", None)
if _st_original:
    _st_os.environ["PYTHONSTARTUP"] = _st_original
    try:
        with open(_st_original, encoding="utf-8") as _st_file:
            exec(compile(_st_file.read(), _st_original, "exec"))
    except Exception:  # a broken start-up file of the user's must not take ours with it
        import traceback as _st_traceback

        _st_traceback.print_exc()
else:
    _st_os.environ.pop("PYTHONSTARTUP", None)


def _st_setup():
    import base64
    import builtins
    import os
    import subprocess
    import sys

    out = sys.__stdout__
    if out is None or not out.isatty():
        return

    def send(text):
        sys.stdout.flush()
        out.write(text)
        out.flush()

    # ---- prompt marks ----

    state = {"ran": False, "failed": False}

    class Prompt:
        """A prompt that carries the marks. readline is told which parts take no room."""

        def __init__(self, text, first):
            self.text = text
            self.first = first

        def __str__(self):
            marks = ""
            if self.first:
                if state["ran"]:
                    marks += "\001\033]133;D;%d\007\002" % (1 if state["failed"] else 0)
                    state["ran"] = state["failed"] = False
                marks += "\001\033]133;A\007\002"
            return marks + self.text + "\001\033]133;B\007\002"

    sys.ps1 = Prompt(str(getattr(sys, "ps1", ">>> ")), True)
    sys.ps2 = Prompt(str(getattr(sys, "ps2", "... ")), False)

    # A statement typed at the prompt is compiled just before it runs: that is where its
    # output starts.
    def audit(event, args):
        if event == "compile" and len(args) > 1 and not state["ran"]:
            name = args[1]
            if isinstance(name, bytes):
                name = name.decode("utf-8", "replace")
            if isinstance(name, str) and (name == "<stdin>" or name.startswith("<python-input")):
                state["ran"] = True
                out.write("\033]133;C\007")
                out.flush()

    sys.addaudithook(audit)

    previous_excepthook = sys.excepthook

    def excepthook(kind, value, trace):
        state["failed"] = True
        previous_excepthook(kind, value, trace)

    sys.excepthook = excepthook

    # ---- pictures ----

    def show_png(data):
        send("\033]1337;File=inline=1;size=%d:%s\007\n" % (len(data), base64.b64encode(data).decode("ascii")))

    def show_formula(tex):
        tex = tex.strip()
        for fence in ("$$", "$"):
            if len(tex) > 2 * len(fence) and tex.startswith(fence) and tex.endswith(fence):
                tex = tex[len(fence):-len(fence)]
                break
        tex = tex.replace("\\displaystyle", "", 1).strip()
        program = os.environ.get("SMARTERTERM_STEX") or "stex"
        sys.stdout.flush()
        try:
            return subprocess.run([program, "--display", "--", tex], stderr=subprocess.DEVNULL, timeout=10).returncode == 0
        except (OSError, subprocess.SubprocessError):
            return False

    def picture(value):
        """Show `value` as a picture if it has one; say whether that was done."""
        if isinstance(value, type):
            return False
        try:
            png = getattr(value, "_repr_png_", None)
            data = png() if callable(png) else None
            if isinstance(data, tuple):  # (data, metadata), as IPython allows
                data = data[0]
            if isinstance(data, bytes) and data:
                show_png(data)
                return True
            module = type(value).__module__ or ""
            if module.startswith("matplotlib.") and callable(getattr(value, "savefig", None)):
                import io

                buffer = io.BytesIO()
                value.savefig(buffer, format="png")
                show_png(buffer.getvalue())
                return True
            latex = getattr(value, "_repr_latex_", None)
            tex = latex() if callable(latex) else None
            if isinstance(tex, str) and tex.strip():
                return show_formula(tex)
        except Exception:
            return False
        return False

    previous_displayhook = sys.displayhook

    def displayhook(value):
        if value is not None and picture(value):
            builtins._ = value
        else:
            previous_displayhook(value)

    sys.displayhook = displayhook

    # ---- plots ----

    # `plt.show()` draws into the terminal, unless the user chose a backend themselves.
    here = os.path.dirname(os.path.abspath(__file__)) if "__file__" in globals() else os.environ.get("SMARTERTERM_PYTHON_DIR")
    if here and "MPLBACKEND" not in os.environ:
        sys.path.append(here)
        os.environ["MPLBACKEND"] = "module://smarterterm_mpl"


try:
    _st_setup()
except Exception:
    pass
del _st_setup, _st_os, _st_original
