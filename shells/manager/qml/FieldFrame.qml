import QtQuick
import SentiManager

Rectangle {
    property bool focused: false

    radius: Theme.radius
    color: focused ? Qt.tint(Theme.fill, Theme.alpha(Theme.accent, Theme.dark ? 0.10 : 0.07)) : Theme.fill

    Behavior on color { ColorAnimation { duration: 120 } }
}
