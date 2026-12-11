import QtQuick
import SentiManager
import QtQuick.Controls.Basic

TextField {
    id: root

    implicitHeight: Theme.controlHeight + 2
    leftPadding: 12
    rightPadding: 12
    color: Theme.text
    font.pixelSize: Theme.sizeBody
    placeholderTextColor: Theme.textFaint
    selectionColor: Theme.accent
    selectedTextColor: Theme.accentText
    verticalAlignment: TextInput.AlignVCenter
    selectByMouse: true

    background: FieldFrame { focused: root.activeFocus }
}
