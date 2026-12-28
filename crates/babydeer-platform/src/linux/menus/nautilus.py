"""Right-click menu of GNOME Files, loaded by nautilus-python."""

from gi.repository import Gio, GObject, Nautilus

TITLE = @TITLE@
PROGRAM = @PROGRAM@
# Name, label, only for archives, arguments
ENTRIES = @ENTRIES@
ARCHIVES = @ENDINGS@


class BabyDeerMenu(GObject.GObject, Nautilus.MenuProvider):
    # Since Nautilus 43 the files are the only argument, before it was the second.
    def get_file_items(self, *arguments):
        files = arguments[-1]
        paths = [file.get_location().get_path() for file in files]
        # Files on a server have no path.
        if not paths or not all(paths):
            return []
        archives = all(
            not file.is_directory() and path.lower().endswith(ARCHIVES)
            for file, path in zip(files, paths)
        )
        menu = Nautilus.Menu()
        for name, label, only_archives, command in ENTRIES:
            if only_archives and not archives:
                continue
            item = Nautilus.MenuItem(name="BabyDeer::" + name, label=label)
            item.connect("activate", self._run, command + paths)
            menu.append_item(item)
        top = Nautilus.MenuItem(name="BabyDeer::menu", label=TITLE)
        top.set_submenu(menu)
        return [top]

    def get_background_items(self, *arguments):
        return []

    def _run(self, _item, arguments):
        # GLib.spawn_async would leave out all files from the first name on that is
        # not in UTF-8.
        Gio.Subprocess.new([PROGRAM] + arguments, Gio.SubprocessFlags.NONE)
