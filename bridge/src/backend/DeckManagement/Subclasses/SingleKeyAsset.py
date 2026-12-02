class SingleKeyAsset:
    """StreamController-compatible base asset holder for key images/videos."""

    def __init__(
        self,
        controller_input=None,
        media_path: str = None,
        image=None,
        size: float = None,
        valign: float = None,
        halign: float = None,
        *args,
        **kwargs,
    ):
        self.controller_input = controller_input
        self.media_path = media_path
        self.image = image
        self.size = size
        self.valign = valign
        self.halign = halign
        for k, v in kwargs.items():
            setattr(self, k, v)

    def get_raw_image(self):
        return self.image
