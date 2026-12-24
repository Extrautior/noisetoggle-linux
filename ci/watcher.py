"""The part of the Plasma panel that tray icons register with."""
import dbus, dbus.service
from dbus.mainloop.glib import DBusGMainLoop
from gi.repository import GLib

DBusGMainLoop(set_as_default=True)
NAME = "org.kde.StatusNotifierWatcher"

class Watcher(dbus.service.Object):
    @dbus.service.method(NAME, in_signature="s")
    def RegisterStatusNotifierItem(self, service):
        print("registered", service, flush=True)

owned = dbus.service.BusName(NAME, dbus.SessionBus())
Watcher(owned, "/StatusNotifierWatcher")
GLib.MainLoop().run()
