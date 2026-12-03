class KeyLayout:
    """StreamController-compatible KeyLayout descriptor stub."""

    def __init__(self, controller_input=None, *args, **kwargs):
        self.controller_input = controller_input
        for k, v in kwargs.items():
            setattr(self, k, v)
