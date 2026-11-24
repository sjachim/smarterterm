"""A matplotlib backend that draws figures into the terminal as inline images.

smarterterm selects it for the Python prompt (MPLBACKEND=module://smarterterm_mpl): `plt.show()`
then prints every open figure where the cursor is and closes them, as a notebook would.
"""

import base64
import io
import sys

from matplotlib._pylab_helpers import Gcf
from matplotlib.backend_bases import FigureManagerBase
from matplotlib.backends.backend_agg import FigureCanvasAgg


def _print(figure):
    buffer = io.BytesIO()
    figure.savefig(buffer, format="png")
    data = buffer.getvalue()
    out = sys.__stdout__
    sys.stdout.flush()
    out.write("\033]1337;File=inline=1;size=%d:%s\007\n" % (len(data), base64.b64encode(data).decode("ascii")))
    out.flush()


class FigureManager(FigureManagerBase):
    def show(self):
        _print(self.canvas.figure)


class FigureCanvas(FigureCanvasAgg):
    manager_class = FigureManager


def show(*args, **kwargs):
    for manager in Gcf.get_all_fig_managers():
        _print(manager.canvas.figure)
    Gcf.destroy_all()
