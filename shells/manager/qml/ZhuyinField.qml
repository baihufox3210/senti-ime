import QtQuick
import SentiManager

Field {
    id: root

    readonly property var dachen: ({
        "1": "ㄅ", "q": "ㄆ", "a": "ㄇ", "z": "ㄈ",
        "2": "ㄉ", "w": "ㄊ", "s": "ㄋ", "x": "ㄌ",
        "e": "ㄍ", "d": "ㄎ", "c": "ㄏ",
        "r": "ㄐ", "f": "ㄑ", "v": "ㄒ",
        "5": "ㄓ", "t": "ㄔ", "g": "ㄕ", "b": "ㄖ",
        "y": "ㄗ", "h": "ㄘ", "n": "ㄙ",
        "u": "ㄧ", "j": "ㄨ", "m": "ㄩ",
        "8": "ㄚ", "i": "ㄛ", "k": "ㄜ", ",": "ㄝ",
        "9": "ㄞ", "o": "ㄟ", "l": "ㄠ", ".": "ㄡ",
        "0": "ㄢ", "p": "ㄣ", ";": "ㄤ", "/": "ㄥ", "-": "ㄦ"
    })
    readonly property var tones: ({ "6": "ˊ", "3": "ˇ", "4": "ˋ", "7": "˙" })

    inputMethodHints: Qt.ImhLatinOnly | Qt.ImhNoPredictiveText

    function put(value) {
        if (selectedText.length > 0)
            remove(selectionStart, selectionEnd)
        insert(cursorPosition, value)
    }

    function separate() {
        const before = text.slice(0, cursorPosition)
        if (before.length > 0 && !before.endsWith(" "))
            put(" ")
    }

    Keys.onPressed: event => {
        if (event.modifiers & (Qt.ControlModifier | Qt.AltModifier | Qt.MetaModifier))
            return
        const key = event.text
        if (key === " ") {
            separate()
        } else if (root.tones[key] !== undefined) {
            put(root.tones[key])
            separate()
        } else if (root.dachen[key] !== undefined) {
            put(root.dachen[key])
        } else {
            return
        }
        event.accepted = true
    }
}
