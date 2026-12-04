#include "session.h"

#include <QVariantMap>

namespace {

constexpr uint64_t kCtx = 1;
constexpr const char *kProgram = "senti-ime-manager";

uint32_t namedOf(int key) {
    switch (key) {
    case Qt::Key_Backspace: return IME_KEY_BACKSPACE;
    case Qt::Key_Return:
    case Qt::Key_Enter: return IME_KEY_ENTER;
    case Qt::Key_Escape: return IME_KEY_ESCAPE;
    case Qt::Key_Tab: return IME_KEY_TAB;
    case Qt::Key_Left: return IME_KEY_LEFT;
    case Qt::Key_Right: return IME_KEY_RIGHT;
    case Qt::Key_Up: return IME_KEY_UP;
    case Qt::Key_Down: return IME_KEY_DOWN;
    case Qt::Key_Delete: return IME_KEY_DELETE;
    case Qt::Key_Home: return IME_KEY_HOME;
    case Qt::Key_End: return IME_KEY_END;
    case Qt::Key_PageUp: return IME_KEY_PAGE_UP;
    case Qt::Key_PageDown: return IME_KEY_PAGE_DOWN;
    default: return IME_KEY_NONE;
    }
}

uint32_t unicodeOf(int key, const QString &text, bool shift) {
    if (text.size() >= 1 && text.at(0).unicode() >= 0x20 && text.at(0).unicode() != 0x7f) {
        const auto cps = text.toUcs4();
        if (cps.size() == 1) return cps.first();
    }
    if (key >= 0x20 && key <= 0x7e) {
        if (key >= 'A' && key <= 'Z' && !shift) return static_cast<uint32_t>(key - 'A' + 'a');
        return static_cast<uint32_t>(key);
    }
    return 0;
}

uint32_t modsOf(int qtMods) {
    uint32_t m = 0;
    if (qtMods & Qt::ShiftModifier) m |= IME_MOD_SHIFT;
    if (qtMods & Qt::ControlModifier) m |= IME_MOD_CTRL;
    if (qtMods & Qt::AltModifier) m |= IME_MOD_ALT;
    if (qtMods & Qt::MetaModifier) m |= IME_MOD_SUPER;
    return m;
}

int charsInBytes(const QString &text, int bytes) {
    return QString::fromUtf8(text.toUtf8().left(bytes)).size();
}

}

ImeSession::ImeSession(QObject *parent) : QObject(parent) {
    const QByteArray endpoint = qgetenv("SENTI_IME_ENDPOINT");
    client_ = ime_client_new(endpoint.isEmpty() ? nullptr : endpoint.constData());
    retry_.setInterval(1000);
    connect(&retry_, &QTimer::timeout, this, [this] { watch(); });
    retry_.start();
    watch();
}

ImeSession::~ImeSession() {
    notifier_.reset();
    ime_client_free(client_);
}

void ImeSession::setConnected(bool value) {
    if (connected_ == value) return;
    connected_ = value;
    emit connectedChanged();
}

void ImeSession::watch() {
    const int fd = ime_client_fd(client_);
    setConnected(fd >= 0);
    if (fd == watchedFd_ && notifier_) return;
    notifier_.reset();
    watchedFd_ = fd;
    if (fd < 0) return;
    notifier_ = std::make_unique<QSocketNotifier>(fd, QSocketNotifier::Read);
    connect(notifier_.get(), &QSocketNotifier::activated, this, [this] {
        ime_client_read_ready(client_);
        apply();
        if (ime_client_current_fd(client_) != watchedFd_) {
            notifier_.reset();
            watchedFd_ = -1;
            setConnected(false);
            clearComposition();
        }
    });
}

void ImeSession::clearComposition() {
    if (!preedit_.isEmpty() || preeditCursor_ != 0) {
        preedit_.clear();
        preeditCursor_ = 0;
        emit preeditChanged();
    }
    if (!candidates_.isEmpty()) {
        candidates_.clear();
        candidateSelected_ = 0;
        emit candidatesChanged();
    }
}

void ImeSession::focusIn() {
    focused_ = true;
    ime_focus_in(client_, kCtx, kProgram, IME_CAP_PREEDIT | IME_CAP_SURROUNDING_TEXT);
    apply();
    watch();
}

void ImeSession::focusOut() {
    focused_ = false;
    ime_focus_out(client_, kCtx);
    apply();
    clearComposition();
}

void ImeSession::reset() {
    ime_reset(client_, kCtx);
    apply();
    clearComposition();
}

bool ImeSession::handleKey(int qtKey, const QString &text, int modifiers) {
    const uint32_t named = namedOf(qtKey);
    const uint32_t uni = named ? 0 : unicodeOf(qtKey, text, modifiers & Qt::ShiftModifier);
    if (!named && uni == 0) return false;
    const int handled = ime_key(client_, kCtx, uni, named, modsOf(modifiers));
    apply();
    watch();
    return handled != 0;
}

void ImeSession::pickCandidate(int index) {
    if (index < 0 || index >= 9) return;
    ime_key(client_, kCtx, static_cast<uint32_t>('1' + index), IME_KEY_NONE, 0);
    apply();
}

void ImeSession::setSurrounding(const QString &text, int cursorChars) {
    const QByteArray utf8 = text.toUtf8();
    const int bytes = text.left(cursorChars).toUtf8().size();
    ime_surrounding(client_, kCtx, utf8.constData(), static_cast<uint32_t>(bytes));
    apply();
}

void ImeSession::apply() {
    ime_client_drain(client_, &ImeSession::onAction, this);
}

void ImeSession::onAction(void *user, const ImeAction *a) {
    auto *self = static_cast<ImeSession *>(user);
    switch (a->kind) {
    case IME_ACT_COMMIT:
        self->clearComposition();
        emit self->committed(QString::fromUtf8(a->text));
        break;

    case IME_ACT_PREEDIT_BEGIN:
        self->nextPreedit_.clear();
        self->nextPreeditText_.clear();
        self->nextCursorBytes_ = static_cast<int>(a->value);
        break;

    case IME_ACT_PREEDIT_SEG: {
        const QString seg = QString::fromUtf8(a->text);
        self->nextPreeditText_ += seg;
        self->nextPreedit_.append(QVariantMap{{"text", seg}, {"style", static_cast<int>(a->value)}});
        break;
    }

    case IME_ACT_PREEDIT_END:
        self->preedit_ = self->nextPreedit_;
        self->preeditCursor_ = charsInBytes(self->nextPreeditText_, self->nextCursorBytes_);
        emit self->preeditChanged();
        break;

    case IME_ACT_CANDS_BEGIN:
        self->nextCandidates_.clear();
        self->nextSelected_ = static_cast<int>(a->value);
        break;

    case IME_ACT_CAND: self->nextCandidates_.append(QString::fromUtf8(a->text)); break;

    case IME_ACT_CANDS_END:
        self->candidates_ = self->nextCandidates_;
        self->candidateSelected_ = self->nextSelected_;
        emit self->candidatesChanged();
        break;
    }
}
