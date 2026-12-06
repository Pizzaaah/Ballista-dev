class BackgroundImage:
    def __init__(self, deck_controller=None, media_path: str = None, fps: int = 30, loop: bool = True):
        self.deck_controller = deck_controller
        self.media_path = media_path
        self.fps = fps
        self.loop = loop


class ScreenSaver:
    def __init__(self):
        self.showing = False

    def show(self):
        self.showing = True

    def hide(self):
        self.showing = False


class _LabelManager:
    def __init__(self, controller_input=None):
        self.controller_input = controller_input
        self.action_labels = {}
        self.user_labels = {}

    def _emit_label(self, label, position: str):
        ci = self.controller_input
        if ci is None:
            return
        runner = getattr(getattr(ci, "deck_controller", None), "runner", None)
        slot = getattr(ci, "_ballista_slot", None)
        if runner is None or slot is None:
            return
        if label is None:
            runner.emit_set_label(slot, "", position=position)
            return
        text = getattr(label, "text", label)
        text_str = "" if text is None else str(text)
        runner.emit_set_label(
            slot,
            text_str,
            position=position,
            color=getattr(label, "color", None),
            font_family=getattr(label, "font_family", None),
            font_size=getattr(label, "font_size", None),
            outline_width=getattr(label, "outline_width", None),
            outline_color=getattr(label, "outline_color", None),
        )

    def set_action_label(self, label=None, position="bottom", update=True):
        self.action_labels[position] = label
        self._emit_label(label, position)

    def set_user_label(self, label=None, position="bottom", update=True):
        self.user_labels[position] = label
        self._emit_label(label, position)

    def clear_action_labels(self, update=True):
        for pos in ("top", "center", "bottom"):
            self.set_action_label(label=None, position=pos, update=update)


class _LayoutManager:
    def set_action_layout(self, layout=None, update=True):
        pass


class _BackgroundManager:
    def set_action_color(self, color=None):
        pass


class _ActionPermissionManager:
    def __init__(self):
        self._img_idx = 0
        self._bg_idx = 0
        self._label_indices = [0, 0, 0]

    def get_image_control_index(self):
        return self._img_idx

    def set_image_control_index(self, idx, reload_pages=False, reload_self=False):
        self._img_idx = idx

    def get_background_control_index(self):
        return self._bg_idx

    def set_background_control_index(self, idx, reload_pages=False, reload_self=False):
        self._bg_idx = idx

    def get_label_control_index(self, label_idx):
        if 0 <= label_idx < len(self._label_indices):
            return self._label_indices[label_idx]
        return 0

    def set_label_control_index(self, label_idx, idx, reload_pages=False, reload_self=False):
        if 0 <= label_idx < len(self._label_indices):
            self._label_indices[label_idx] = idx

    def get_label_control_indices(self):
        return list(self._label_indices)


class ControllerInputState:
    def __init__(self, controller_input=None, state: int = 0):
        self.controller_input = controller_input
        self.state = state
        self.action_permission_manager = _ActionPermissionManager()
        self.label_manager = _LabelManager(controller_input=controller_input)
        self.layout_manager = _LayoutManager()
        self.background_manager = _BackgroundManager()

    def set_image(self, image=None, update=True):
        pass

    def set_video(self, video=None, update=True):
        pass

    def show_error(self, duration: int = -1):
        pass

    def hide_error(self):
        pass

    def show_overlay(self, image, duration: int = -1):
        pass

    def hide_overlay(self):
        pass


class ControllerInput:
    def __init__(self, deck_controller=None, identifier=None, slot: str = None):
        self.deck_controller = deck_controller
        self.identifier = identifier
        self._ballista_slot = slot
        self.state = 0
        self.states = {0: ControllerInputState(self, 0)}

    def get_active_state(self):
        return self.states.get(self.state, self.states[0])

    def set_state(self, state: int, update_sidebar: bool = False):
        self.state = state
        if state not in self.states:
            self.states[state] = ControllerInputState(self, state)

    def update(self):
        dc = self.deck_controller
        if dc is None or dc.runner is None:
            return
        ident_str = str(self.identifier or "")
        is_touch = (
            getattr(self.identifier, "input_type", "") == "touchscreens"
            or "touchscreen" in ident_str.lower()
            or (self._ballista_slot and self._ballista_slot.endswith("touchscreen"))
        )
        if not is_touch:
            return
        slot = self._ballista_slot
        if not slot:
            for s, act in list(dc.runner.actions.items()):
                if s == "touchscreen" or s.endswith("::touchscreen"):
                    slot = s
                    break
        if not slot:
            return
        page = dc.active_page
        bg_path = page.get_background_image(self.identifier, self.state) if (page and hasattr(page, "get_background_image")) else None
        if bg_path:
            try:
                with open(bg_path, "rb") as f:
                    raw = f.read()
                if raw:
                    dc.runner.emit_set_frame(slot, raw, fmt="png")
            except OSError:
                pass


class ControllerKey(ControllerInput):
    pass


class ControllerDial(ControllerInput):
    pass


class ControllerTouchScreen(ControllerInput):
    pass


class MockDeck:
    KEY_COUNT = 8

    def __init__(self, rows: int = 2, cols: int = 4, serial: str = "BALLISTA-DECK"):
        self._rows = rows
        self._cols = cols
        self._serial = serial
        self._dial_callback = None
        self._touchscreen_callback = None
        self._strip_size = (800, 100)
        self._dial_count = 4

    def key_layout(self):
        return (self._rows, self._cols)

    def get_serial_number(self) -> str:
        return self._serial

    def deck_type(self) -> str:
        return "Stream Deck +"

    def is_visual(self) -> bool:
        return True

    def key_image_format(self) -> dict:
        return {"size": (120, 120), "format": "JPEG", "flip": (False, False), "rotation": 0}

    def touchscreen_image_format(self) -> dict:
        return {"size": self._strip_size, "format": "JPEG", "flip": (False, False), "rotation": 0}

    def set_dial_callback(self, callback):
        self._dial_callback = callback

    def set_touchscreen_callback(self, callback):
        self._touchscreen_callback = callback

    def set_touchscreen_image(self, image_bytes, x_pos=0, y_pos=0, width=None, height=None):
        pass


class _DialGlowItem:
    def __init__(self, index: int, dial_box):
        self.index = index
        self._dial_box = dial_box
        self._classes = set()

    def add_css_class(self, cls: str):
        if cls not in self._classes:
            self._classes.add(cls)
            self._dial_box._notify_changed()

    def remove_css_class(self, cls: str):
        if cls in self._classes:
            self._classes.remove(cls)
            self._dial_box._notify_changed()


class _DialBoxProxy:
    def __init__(self, dc, count: int = 6):
        self._dc = dc
        self.dials = [_DialGlowItem(i, self) for i in range(count)]
        self._last_emitted = None

    def _notify_changed(self):
        active = [d.index for d in self.dials if "touchpulse-dial-glow" in d._classes]
        if active != self._last_emitted:
            self._last_emitted = list(active)
            if self._dc.runner is not None:
                self._dc.runner.emit_highlight_dials(active)


class _DeckConfigProxy:
    def __init__(self, dc):
        self.dial_box = _DialBoxProxy(dc)
        self.screenbar = None


class _PageSettingsProxy:
    def __init__(self, dc):
        self.deck_config = _DeckConfigProxy(dc)


class _DeckStackChildProxy:
    def __init__(self, dc):
        self.page_settings = _PageSettingsProxy(dc)


class DeckController:
    def __init__(self, runner=None):
        self.runner = runner
        self.deck = MockDeck()
        self.serial_number = self.deck.get_serial_number()
        self.active_page = None
        self.keys = {}
        self.dials = {}
        self.touchscreens = {}
        self._inputs = {}
        self.screen_saver = ScreenSaver()
        self.brightness = 80
        self.dial_event_callback = None
        self.touchscreen_event_callback = None
        self.own_deck_stack_child = _DeckStackChildProxy(self)

    def get_own_deck_stack_child(self):
        return self.own_deck_stack_child

    def get_input(self, input_ident, slot: str = None):
        if input_ident is None:
            return None
        key = slot if slot else str(input_ident)
        if key not in self._inputs:
            self._inputs[key] = ControllerInput(self, input_ident, slot=slot)
        elif slot and self._inputs[key]._ballista_slot is None:
            self._inputs[key]._ballista_slot = slot
        return self._inputs[key]

    def get_page_for_input(self, input_ident):
        return self.active_page

    def load_page(self, page, load_brightness: bool = True, load_screensaver: bool = True, load_background: bool = True, allow_reload: bool = True):
        self.active_page = page

    def set_brightness(self, value: int):
        self.brightness = max(0, min(100, int(value)))
        if self.runner:
            self.runner.emit("set_brightness", {"brightness": self.brightness})

    def get_brightness(self) -> int:
        return self.brightness
