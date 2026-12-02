from .SingleKeyAsset import SingleKeyAsset


class KeyVideo(SingleKeyAsset):
    """StreamController-compatible KeyVideo subclass."""

    def __init__(
        self,
        controller_input=None,
        media_path: str = None,
        fps: int = 30,
        loop: bool = True,
        size: float = None,
        valign: float = None,
        halign: float = None,
        *args,
        **kwargs,
    ):
        super().__init__(
            controller_input=controller_input,
            media_path=media_path,
            image=None,
            size=size,
            valign=valign,
            halign=halign,
            *args,
            **kwargs,
        )
        self.fps = fps
        self.loop = loop
