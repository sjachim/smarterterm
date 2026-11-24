# smarterterm's integration for the Python prompt, loaded through PYTHONSTARTUP.
#
# It tells the terminal where prompts and output start and whether a statement raised (OSC 133,
# as the shell scripts do), and shows values that have a picture of themselves as that picture:
# images and plots inline, formulas typeset. The user's own start-up file runs first. IPython
# reads this file too and is hooked up through its own events and renderers.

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

    def figure_png(figure):
        import io

        buffer = io.BytesIO()
        figure.savefig(buffer, format="png")
        return buffer.getvalue()

    # `plt.show()` draws into the terminal, unless the user chose a backend themselves.
    here = os.environ.get("SMARTERTERM_PYTHON_DIR")
    if here and "MPLBACKEND" not in os.environ:
        sys.path.append(here)
        os.environ["MPLBACKEND"] = "module://smarterterm_mpl"

    # ---- IPython: its own events mark the cells, its renderers show the pictures ----

    ipython = globals().get("get_ipython")
    shell = ipython() if callable(ipython) else None
    if shell is not None:
        def before_cell(*_):
            send("\033]133;C\007")

        def after_cell(result=None):
            failed = result is not None and not getattr(result, "success", True)
            send("\033]133;D;%d\007\033]133;A\007" % (1 if failed else 0))

        shell.events.register("pre_run_cell", before_cell)
        shell.events.register("post_run_cell", after_cell)
        send("\033]133;A\007")

        def render_png(data, metadata=None):
            show_png(base64.b64decode(data) if isinstance(data, str) else data)

        def render_latex(data, metadata=None):
            if not show_formula(data):
                print(data)

        renderers = getattr(shell, "mime_renderers", None)
        if renderers is not None:
            renderers["image/png"] = render_png
            renderers["text/latex"] = render_latex
            # Assigned, not appended to: IPython switches formatters on when the list is set.
            active = list(shell.display_formatter.active_types)
            shell.display_formatter.active_types = active + [kind for kind in ("image/png", "text/latex") if kind not in active]
            shell.display_formatter.formatters["image/png"].for_type_by_name("matplotlib.figure", "Figure", figure_png)
        return

    # ---- the plain prompt: marks ----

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

    # ---- the plain prompt: pictures ----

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
                show_png(figure_png(value))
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


try:
    _st_setup()
except Exception:
    pass
del _st_setup, _st_os, _st_original
