from .SingleKeyAsset import SingleKeyAsset


class KeyImage(SingleKeyAsset):
    """StreamController-compatible KeyImage subclass."""

    def __init__(
        self,
        controller_input=None,
        image=None,
        media_path: str = None,
        size: float = None,
        valign: float = None,
        halign: float = None,
        *args,
        **kwargs,
    ):
        super().__init__(
            controller_input=controller_input,
            media_path=media_path,
            image=image,
            size=size,
            valign=valign,
            halign=halign,
            *args,
            **kwargs,
        )
