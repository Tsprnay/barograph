# The window that opens with Barograph.dmg, for dmgbuild.
import os

image = os.path.join("target", "image")

format = "UDZO"
files = [os.path.join(image, "Barograph.app")]
symlinks = {"Applications": "/Applications"}
icon = os.path.join(image, "Barograph.app", "Contents", "Resources", "Barograph.icns")

background = os.path.join("mac", "background.png")  # and background@2x.png
# The background and the title bar.
window_rect = ((200, 200), (660, 420 + 32))
default_view = "icon-view"
icon_size = 144
text_size = 14
icon_locations = {"Barograph.app": (165, 185), "Applications": (495, 185)}
