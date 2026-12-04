import QtQuick
import SentiManager

FocusScope {
    id: root

    property string text: ""
    property int cursor: 0
    property string placeholderText: ""
    readonly property alias session: ime
    readonly property bool composing: ime.preedit.length > 0

    signal accepted

    implicitHeight: Theme.controlHeight
    activeFocusOnTab: true

    function insert(value) {
        text = text.slice(0, cursor) + value + text.slice(cursor)
        cursor += value.length
    }

    function clear() {
        text = ""
        cursor = 0
        ime.reset()
    }

    function syncSurrounding() {
        ime.setSurrounding(text, cursor)
    }

    onTextChanged: Qt.callLater(syncSurrounding)
    onCursorChanged: Qt.callLater(syncSurrounding)
    onActiveFocusChanged: {
        if (activeFocus) {
            ime.focusIn()
            syncSurrounding()
        } else {
            ime.focusOut()
        }
    }
    Component.onCompleted: if (activeFocus) ime.focusIn()

    ImeSession {
        id: ime
        onCommitted: value => root.insert(value)
    }

    Keys.onPressed: event => {
        if (event.key === Qt.Key_Shift || event.key === Qt.Key_Control
                || event.key === Qt.Key_Alt || event.key === Qt.Key_Meta
                || event.key === Qt.Key_AltGr || event.key === Qt.Key_CapsLock) {
            return
        }
        if (ime.handleKey(event.key, event.text, event.modifiers)) {
            event.accepted = true
            return
        }
        const plain = (event.modifiers & (Qt.ControlModifier | Qt.AltModifier | Qt.MetaModifier)) === 0
        event.accepted = true
        switch (event.key) {
        case Qt.Key_Backspace:
            if (cursor > 0) {
                text = text.slice(0, cursor - 1) + text.slice(cursor)
                cursor -= 1
            }
            break
        case Qt.Key_Delete:
            text = text.slice(0, cursor) + text.slice(cursor + 1)
            break
        case Qt.Key_Left: cursor = Math.max(0, cursor - 1); break
        case Qt.Key_Right: cursor = Math.min(text.length, cursor + 1); break
        case Qt.Key_Home: cursor = 0; break
        case Qt.Key_End: cursor = text.length; break
        case Qt.Key_Return:
        case Qt.Key_Enter: root.accepted(); break
        default:
            if (plain && event.text.length > 0 && event.text.charCodeAt(0) >= 32
                    && event.text.charCodeAt(0) !== 127) {
                insert(event.text)
            } else {
                event.accepted = false
            }
        }
    }

    Rectangle {
        anchors.fill: parent
        radius: Theme.radius
        color: Theme.surface
        border.width: root.activeFocus ? 2 : 1
        border.color: root.activeFocus ? Theme.accent : Theme.border
    }

    MouseArea {
        anchors.fill: parent
        onPressed: root.forceActiveFocus()
    }

    readonly property string beforeText: text.slice(0, cursor)
    readonly property string afterText: text.slice(cursor)
    readonly property string preeditText: {
        let s = ""
        for (let i = 0; i < ime.preedit.length; ++i) s += ime.preedit[i].text
        return s
    }

    TextMetrics {
        id: beforeMetrics
        font: beforeLabel.font
        text: root.beforeText
    }
    TextMetrics {
        id: preeditMetrics
        font: beforeLabel.font
        text: root.preeditText.slice(0, ime.preeditCursor)
    }
    TextMetrics {
        id: preeditFull
        font: beforeLabel.font
        text: root.preeditText
    }

    readonly property real caretX: beforeMetrics.advanceWidth + preeditMetrics.advanceWidth

    Item {
        id: viewport
        anchors.fill: parent
        anchors.leftMargin: 12
        anchors.rightMargin: 12
        clip: true

        Text {
            anchors.verticalCenter: parent.verticalCenter
            visible: root.text.length === 0 && !root.composing
            text: ime.connected ? root.placeholderText : "無法連線到輸入法服務"
            color: Theme.textDim
            font.pixelSize: 14
        }

        Row {
            id: content
            height: parent.height
            x: Math.min(0, viewport.width - root.caretX - 6)

            Text {
                id: beforeLabel
                anchors.verticalCenter: parent.verticalCenter
                text: root.beforeText
                color: Theme.text
                font.pixelSize: 14
                textFormat: Text.PlainText
            }

            Repeater {
                model: ime.preedit
                delegate: Item {
                    id: seg
                    required property var modelData
                    readonly property bool ghost: (modelData.style & 8) !== 0
                    readonly property bool marked: (modelData.style & 2) !== 0
                    width: segText.implicitWidth
                    height: content.height

                    Rectangle {
                        anchors.verticalCenter: parent.verticalCenter
                        width: parent.width
                        height: segText.implicitHeight
                        color: Theme.accent
                        opacity: seg.marked ? 0.28 : 0
                    }
                    Text {
                        id: segText
                        anchors.verticalCenter: parent.verticalCenter
                        text: seg.modelData.text
                        textFormat: Text.PlainText
                        font.pixelSize: 14
                        font.underline: (seg.modelData.style & 1) !== 0
                        font.italic: seg.ghost
                        font.bold: (seg.modelData.style & 4) !== 0
                        color: seg.ghost ? Theme.textDim : Theme.text
                    }
                }
            }

            Text {
                anchors.verticalCenter: parent.verticalCenter
                text: root.afterText
                color: Theme.text
                font.pixelSize: 14
                textFormat: Text.PlainText
            }
        }

        Rectangle {
            id: caret
            x: content.x + root.caretX
            anchors.verticalCenter: parent.verticalCenter
            width: 1.5
            height: 18
            color: Theme.text
            visible: root.activeFocus && blink
            property bool blink: true

            Timer {
                interval: 530
                running: root.activeFocus
                repeat: true
                onTriggered: caret.blink = !caret.blink
                onRunningChanged: caret.blink = true
            }
        }
    }

    Rectangle {
        id: popup
        visible: ime.candidates.length > 0 && root.activeFocus
        z: 20
        x: Math.max(0, Math.min(viewport.x + content.x + root.caretX - 8, root.width - width))
        y: -height - 6
        width: Math.max(120, list.implicitWidth + 16)
        height: list.implicitHeight + 12
        radius: Theme.radius
        color: Theme.surface
        border.color: Theme.border

        Column {
            id: list
            anchors.centerIn: parent
            spacing: 2

            Repeater {
                model: ime.candidates
                delegate: Rectangle {
                    id: cand
                    required property string modelData
                    required property int index
                    readonly property bool selected: index === ime.candidateSelected
                    width: Math.max(104, label.implicitWidth + 16)
                    height: 28
                    radius: 6
                    color: selected ? Theme.accent : (hover.hovered ? Theme.surfaceHover : "transparent")

                    HoverHandler { id: hover }
                    TapHandler { onTapped: ime.pickCandidate(cand.index) }

                    Text {
                        id: label
                        anchors.verticalCenter: parent.verticalCenter
                        anchors.left: parent.left
                        anchors.leftMargin: 8
                        text: (cand.index + 1) + ".  " + cand.modelData
                        textFormat: Text.PlainText
                        font.pixelSize: 14
                        color: cand.selected ? Theme.accentText : Theme.text
                    }
                }
            }
        }
    }
}
