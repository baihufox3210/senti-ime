import QtQuick
import SentiManager
import QtQuick.Controls.Basic

FocusScope {
    id: root

    property string text: ""
    property int cursor: 0
    property string placeholderText: ""
    property bool framed: true
    property int fontSize: Theme.sizeBody
    readonly property alias session: ime
    readonly property bool composing: ime.preedit.length > 0

    signal accepted

    implicitHeight: Theme.controlHeight + 2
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

    FieldFrame {
        anchors.fill: parent
        visible: root.framed
        focused: root.activeFocus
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
            color: Theme.textFaint
            font.pixelSize: root.fontSize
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
                font.pixelSize: root.fontSize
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
                        font.pixelSize: root.fontSize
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
                font.pixelSize: root.fontSize
                textFormat: Text.PlainText
            }
        }

        Rectangle {
            id: caret
            x: content.x + root.caretX
            anchors.verticalCenter: parent.verticalCenter
            width: 2
            height: root.fontSize + 5
            radius: 1
            color: Theme.accent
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

    function popupY(count, h) {
        if (count === 0) return 0
        const top = root.mapToItem(null, 0, 0).y
        return top >= h + 16 ? -h - 8 : root.height + 8
    }

    Popup {
        id: popup
        visible: ime.candidates.length > 0 && root.activeFocus && root.visible
        closePolicy: Popup.NoAutoClose
        focus: false
        margins: 8
        padding: 6
        x: Math.max(0, Math.min(viewport.x + content.x + root.caretX - 8, root.width - width))
        y: root.popupY(ime.candidates.length, height)
        enter: null
        exit: null

        background: Elevated {
            radius: Theme.radius
            depth: 1.2
        }

        contentItem: Column {
            id: list
            spacing: 2

            readonly property int pageSize: 9
            readonly property int total: ime.candidates.length
            readonly property int base: Math.floor(ime.candidateSelected / pageSize) * pageSize
            readonly property var page: ime.candidates.slice(base, base + pageSize)
            readonly property real rowWidth: {
                let w = 120
                for (let i = 0; i < rows.count; ++i) {
                    const r = rows.itemAt(i)
                    if (r) w = Math.max(w, r.contentWidth)
                }
                return w
            }

            Repeater {
                id: rows
                model: list.page
                delegate: Rectangle {
                    id: cand
                    required property string modelData
                    required property int index
                    readonly property bool selected: list.base + index === ime.candidateSelected
                    readonly property real contentWidth: label.implicitWidth + 20
                    width: list.rowWidth
                    height: 30
                    radius: Theme.radius - 2
                    color: selected ? Theme.accent : (hover.hovered ? Theme.fill : "transparent")

                    HoverHandler { id: hover }
                    TapHandler { onTapped: ime.pickCandidate(cand.index) }

                    Row {
                        id: label
                        anchors.verticalCenter: parent.verticalCenter
                        anchors.left: parent.left
                        anchors.leftMargin: 10
                        spacing: 10
                        Text {
                            anchors.baseline: candText.baseline
                            text: cand.index + 1
                            font.pixelSize: 11
                            font.features: { "tnum": 1 }
                            color: cand.selected ? Theme.alpha(Theme.accentText, 0.7) : Theme.textFaint
                        }
                        Text {
                            id: candText
                            text: cand.modelData
                            textFormat: Text.PlainText
                            font.pixelSize: root.fontSize + 1
                            color: cand.selected ? Theme.accentText : Theme.text
                        }
                    }
                }
            }

            Text {
                visible: list.total > list.pageSize
                width: list.rowWidth
                height: 22
                horizontalAlignment: Text.AlignHCenter
                verticalAlignment: Text.AlignVCenter
                text: (list.base / list.pageSize + 1) + " / " + Math.ceil(list.total / list.pageSize)
                color: Theme.textFaint
                font.pixelSize: 11
                font.features: { "tnum": 1 }
            }
        }
    }
}
