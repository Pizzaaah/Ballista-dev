from copy import deepcopy


class KeyLabel:
    """StreamController-compatible KeyLabel subclass for per-position key labels."""

    def __init__(
        self,
        controller_input=None,
        text: str = "",
        font_size: int = None,
        font_family: str = None,
        color=None,
        outline_width: int = None,
        outline_color=None,
        font_weight: int = None,
        style: str = None,
        alignment: str = None,
        *args,
        **kwargs,
    ):
        self.controller_input = controller_input
        self.text = "" if text is None else str(text)
        self.font_size = font_size
        self.font_family = font_family
        self.color = color
        self.outline_width = outline_width
        self.outline_color = outline_color
        self.font_weight = font_weight
        self.style = style
        self.alignment = alignment
        for k, v in kwargs.items():
            setattr(self, k, v)

    def get_text(self) -> str:
        return self.text

    def set_text(self, text: str):
        self.text = "" if text is None else str(text)

    def copy(self) -> "KeyLabel":
        return KeyLabel(
            controller_input=self.controller_input,
            text=self.text,
            font_size=self.font_size,
            font_family=self.font_family,
            color=deepcopy(self.color),
            outline_width=self.outline_width,
            outline_color=deepcopy(self.outline_color),
            font_weight=self.font_weight,
            style=self.style,
            alignment=self.alignment,
        )

    def to_dict(self) -> dict:
        return {
            "text": self.text,
            "font-size": self.font_size,
            "font-family": self.font_family,
            "color": self.color,
            "outline-width": self.outline_width,
            "outline-color": self.outline_color,
            "font-weight": self.font_weight,
            "style": self.style,
            "alignment": self.alignment,
        }

    def __repr__(self) -> str:
        return f"KeyLabel(text={self.text!r}, font_size={self.font_size!r}, color={self.color!r})"
