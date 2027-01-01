// MUMOPOLIS: new file.
#include "ChatWidgets.h"

#include <QtCore/QDateTime>
#include <QtCore/QFileInfo>
#include <QtCore/QJsonArray>
#include <QtCore/QMimeData>
#include <QtCore/QRegularExpression>
#include <QtCore/QSettings>
#include <QtCore/QUrl>
#include <QtGui/QClipboard>
#include <QtGui/QDesktopServices>
#include <QtGui/QDropEvent>
#include <QtGui/QGuiApplication>
#include <QtGui/QImageReader>
#include <QtGui/QKeyEvent>
#include <QtGui/QMovie>
#include <QtGui/QPainter>
#include <QtGui/QPainterPath>
#include <QtGui/QPixmap>
#include <QtWidgets/QDialog>
#include <QtWidgets/QGridLayout>
#include <QtWidgets/QHBoxLayout>
#include <QtWidgets/QMenu>
#include <QtWidgets/QMessageBox>
#include <QtWidgets/QPushButton>
#include <QtWidgets/QScrollArea>
#include <QtWidgets/QToolButton>
#include <QtWidgets/QToolTip>
#include <QtWidgets/QVBoxLayout>

#include <tuple>

namespace Mumopolis {

namespace {
	QString field(const QJsonObject &object, const char *name) {
		return object.value(QLatin1String(name)).toString();
	}

	bool flag(const QJsonObject &object, const char *name) {
		return object.value(QLatin1String(name)).toBool();
	}

	QString emoji(const char *utf8) {
		return QString::fromUtf8(utf8);
	}

	/// The quick reactions.
	const char *const REACTIONS[] = { "👍", "❤️", "😂", "😮", "😢", "🎉" };

	const char *const EMOJI =
		"😀 😃 😄 😁 😆 😅 🤣 😂 🙂 🙃 😉 😊 😇 🥰 😍 🤩 😘 😋 😛 😜 🤪 🤨 🧐 🤓 😎 🥳 😏 😒 😞 😔 😟 🙁 "
		"😣 😫 😩 🥺 😢 😭 😤 😠 😡 🤬 🤯 😳 🥵 🥶 😱 😨 😰 😅 🤗 🤔 🤭 🤫 🤥 😶 😐 😑 😬 🙄 😯 😲 🥱 😴 "
		"🤤 🤐 🤢 🤮 🤧 😷 🤒 🤕 🤠 👻 💀 🤖 👽 💩 👍 👎 👌 ✌️ 🤞 🤘 👏 🙌 🙏 💪 👋 🤝 ❤️ 🧡 💛 💚 💙 💜 "
		"🖤 💔 ✨ ⭐ 🔥 💯 🎉 🎊 🎈 🏆 🥇 🎮 🕹️ 🎲 🎯 🎵 🎧 🎤 ⚔️ 🛡️ 🏹 🐉 🐺 🦊 🐱 🐶 🐸 🍕 🍔 🌮 🍿 ☕ "
		"🍺 🥤 ⏰ 💤 ✅ ❌ ❓ ❗";
} // namespace

QByteArray Pictures::get(const QString &id) {
	const auto found = m_data.constFind(id);
	if (found != m_data.constEnd()) {
		return found.value();
	}
	if (!m_asked.contains(id)) {
		m_asked.insert(id);
		emit wanted(id);
	}
	return {};
}

void Pictures::store(const QString &id, const QByteArray &data) {
	m_data.insert(id, data);
	emit arrived(id);
}

void Pictures::ready(const QString &id) {
	// Ask again, for whoever is still waiting.
	if (m_asked.contains(id) && !m_data.contains(id)) {
		emit wanted(id);
	}
}

void Pictures::clear() {
	m_data.clear();
	m_asked.clear();
}

bool animationsOn() {
	return QSettings().value(QLatin1String("mumopolis/animations"), true).toBool();
}

void setAnimationsOn(bool on) {
	QSettings().setValue(QLatin1String("mumopolis/animations"), on);
}

int chatTextSize() {
	const int size = QSettings().value(QLatin1String("mumopolis/chatTextSize"), 0).toInt();
	return size <= 0 ? 0 : qBound(8, size, 32);
}

void setChatTextSize(int points) {
	QSettings().setValue(QLatin1String("mumopolis/chatTextSize"), points);
}

PictureLabel::PictureLabel(Pictures *pictures, const QJsonObject &picture, int largest, QWidget *parent)
	: QLabel(parent), m_pictures(pictures), m_id(field(picture, "id")), m_animated(flag(picture, "animated")),
	  m_largest(largest) {
	// Room for it before it arrives, so that the list does not jump.
	QSize size(picture.value(QLatin1String("width")).toInt(), picture.value(QLatin1String("height")).toInt());
	if (size.width() > largest || size.height() > largest) {
		size.scale(largest, largest, Qt::KeepAspectRatio);
	}
	setFixedSize(size.expandedTo(QSize(16, 16)));
	setAlignment(Qt::AlignCenter);
	setFrameShape(QFrame::StyledPanel);
	setText(tr("…"));
	connect(pictures, &Pictures::arrived, this, [this](const QString &id) {
		if (id == m_id) {
			load();
		}
	});
	load();
}

void PictureLabel::load() {
	if (!m_data.isEmpty()) {
		return;
	}
	m_data = m_pictures->get(m_id);
	if (m_data.isEmpty()) {
		return;
	}
	setFrameShape(QFrame::NoFrame);
	setText(QString());
	m_buffer.setData(m_data);
	m_buffer.open(QIODevice::ReadOnly);
	if (m_animated) {
		m_movie = new QMovie(&m_buffer, QByteArray(), this);
		m_movie->setScaledSize(size());
		setMovie(m_movie);
		setCursor(Qt::PointingHandCursor);
		m_movie->jumpToFrame(0);
		refresh();
	} else {
		QImage image = QImage::fromData(m_data);
		if (image.width() > width() || image.height() > height()) {
			image = image.scaled(size(), Qt::KeepAspectRatio, Qt::SmoothTransformation);
		}
		setPixmap(QPixmap::fromImage(image));
		setCursor(Qt::PointingHandCursor);
	}
}

void PictureLabel::refresh() {
	if (!m_movie) {
		return;
	}
	if (animationsOn()) {
		m_movie->start();
		setToolTip(tr("Click to stop"));
	} else {
		m_movie->setPaused(true);
		setToolTip(tr("Click to play"));
	}
}

void PictureLabel::mouseReleaseEvent(QMouseEvent *event) {
	QLabel::mouseReleaseEvent(event);
	if (event->button() != Qt::LeftButton) {
		return;
	}
	emit clicked();
	if (m_movie) {
		if (m_movie->state() == QMovie::Running) {
			m_movie->setPaused(true);
			setToolTip(tr("Click to play"));
		} else if (m_movie->state() == QMovie::Paused) {
			m_movie->setPaused(false);
			setToolTip(tr("Click to stop"));
		} else {
			m_movie->start();
			setToolTip(tr("Click to stop"));
		}
	} else if (m_largest > 200) {
		open();
	}
}

void PictureLabel::open() {
	const QImage image = QImage::fromData(m_data);
	if (image.isNull()) {
		return;
	}
	auto *dialog = new QDialog(window());
	dialog->setAttribute(Qt::WA_DeleteOnClose);
	dialog->setWindowTitle(tr("Picture"));
	auto *layout = new QVBoxLayout(dialog);
	auto *area   = new QScrollArea;
	auto *full   = new QLabel;
	full->setPixmap(QPixmap::fromImage(image));
	area->setWidget(full);
	layout->addWidget(area);
	dialog->resize(qMin(image.width() + 40, 1000), qMin(image.height() + 40, 700));
	dialog->show();
}

QString richText(const QString &text) {
	static const QRegularExpression link(
		QLatin1String("\\[([^\\]\\n]{1,200})\\]\\((https?://[^\\s)<>\"]+)\\)|(https?://[^\\s<>\"]+)"),
		QRegularExpression::CaseInsensitiveOption);
	const auto anchor = [](const QString &address) {
		return QString::fromLatin1("<a href=\"%1\">%2</a>")
			.arg(QString::fromLatin1(QUrl(address).toEncoded()).toHtmlEscaped(), address.toHtmlEscaped());
	};
	QString out;
	qsizetype done = 0;
	auto matches   = link.globalMatch(text);
	while (matches.hasNext()) {
		const QRegularExpressionMatch match = matches.next();
		out += text.mid(done, match.capturedStart() - done).toHtmlEscaped();
		if (match.captured(3).isEmpty()) {
			out +=
				match.captured(1).toHtmlEscaped() + QLatin1String(" (") + anchor(match.captured(2)) + QLatin1Char(')');
		} else {
			out += anchor(match.captured(3));
		}
		done = match.capturedEnd();
	}
	out += text.mid(done).toHtmlEscaped();
	return out.replace(QLatin1Char('\n'), QLatin1String("<br>"));
}

void openLink(QWidget *parent, const QString &address) {
	const QUrl url(address);
	const QString scheme = url.scheme().toLower();
	if (scheme != QLatin1String("http") && scheme != QLatin1String("https")) {
		return;
	}
	// The computer's name in the form that cannot imitate another's.
	const QString host = url.host(QUrl::FullyEncoded);
	QMessageBox box(QMessageBox::Question, QObject::tr("Open link"),
					QObject::tr("This link goes to %1.\n\n%2\n\nThat website will see your internet address.")
						.arg(host, QString::fromLatin1(url.toEncoded())),
					QMessageBox::Cancel, parent);
	box.setTextFormat(Qt::PlainText);
	box.setTextInteractionFlags(Qt::TextSelectableByMouse);
	QPushButton *open = box.addButton(QObject::tr("Open"), QMessageBox::AcceptRole);
	QPushButton *copy = box.addButton(QObject::tr("Copy"), QMessageBox::ActionRole);
	box.setDefaultButton(QMessageBox::Cancel);
	box.exec();
	if (box.clickedButton() == open) {
		QDesktopServices::openUrl(url);
	} else if (box.clickedButton() == copy) {
		QGuiApplication::clipboard()->setText(QString::fromLatin1(url.toEncoded()));
	}
}

namespace {
	QLabel *plain(const QString &text) {
		auto *label = new QLabel;
		label->setTextFormat(Qt::PlainText);
		label->setText(text);
		return label;
	}

	void quiet(QLabel *label) {
		// For the chat's text size, which is set by style sheet.
		label->setProperty("quiet", true);
		QFont font = label->font();
		font.setPointSizeF(font.pointSizeF() * 0.85);
		label->setFont(font);
		label->setForegroundRole(QPalette::PlaceholderText);
	}

	QString stateText(const QString &state, bool inChannel) {
		if (state == QLatin1String("queued")) {
			return MessageWidget::tr("waiting to send");
		}
		if (state == QLatin1String("host_full")) {
			return MessageWidget::tr("waiting: the host's storage is full");
		}
		if (state == QLatin1String("failed")) {
			return MessageWidget::tr("could not be delivered");
		}
		if (inChannel) {
			return {};
		}
		if (state == QLatin1String("sent")) {
			return MessageWidget::tr("sent");
		}
		if (state == QLatin1String("delivered")) {
			return MessageWidget::tr("delivered");
		}
		return {};
	}
} // namespace

MessageWidget::MessageWidget(Pictures *pictures, const QJsonObject &message, const QJsonObject &avatar, bool inChannel,
							 QWidget *parent)
	: QFrame(parent), m_message(message) {
	auto *line = new QHBoxLayout(this);
	line->setContentsMargins(6, 4, 6, 4);

	if (avatar.isEmpty()) {
		auto *letter = plain(field(message, "name").left(1).toUpper());
		letter->setFixedSize(32, 32);
		letter->setAlignment(Qt::AlignCenter);
		letter->setFrameShape(QFrame::StyledPanel);
		line->addWidget(letter, 0, Qt::AlignTop);
	} else {
		line->addWidget(new PictureLabel(pictures, avatar, 32), 0, Qt::AlignTop);
	}

	auto *body = new QVBoxLayout;
	body->setSpacing(2);
	line->addLayout(body, 1);

	auto *head     = new QHBoxLayout;
	auto *name     = plain(field(message, "name"));
	QFont boldFont = name->font();
	boldFont.setBold(true);
	name->setFont(boldFont);
	head->addWidget(name);
	const QDateTime sent =
		QDateTime::fromMSecsSinceEpoch(static_cast< qint64 >(message.value(QLatin1String("sent")).toDouble()));
	QString when = sent.date() == QDate::currentDate() ? sent.toString(QLatin1String("HH:mm"))
													   : sent.toString(QLatin1String("d MMM yyyy HH:mm"));
	if (flag(message, "edited")) {
		when += tr(" (edited)");
	}
	if (flag(message, "mine")) {
		const QString state = stateText(field(message, "state"), inChannel);
		if (!state.isEmpty()) {
			when += QLatin1String(" · ") + state;
		}
	}
	auto *time = plain(when);
	quiet(time);
	head->addWidget(time);
	head->addStretch(1);
	auto *more = new QToolButton;
	more->setText(emoji("⋯"));
	more->setAutoRaise(true);
	more->setToolTip(tr("Reply, react and more"));
	// Only ever hidden here: showing a widget that is not yet in the window
	// would flash it up as a window of its own.
	if (flag(message, "deleted")) {
		more->hide();
	}
	head->addWidget(more);
	body->addLayout(head);

	const QJsonObject reply = message.value(QLatin1String("reply")).toObject();
	if (!reply.isEmpty()) {
		auto *quote = plain(tr("↪ %1: %2").arg(field(reply, "name"), field(reply, "text")));
		quiet(quote);
		quote->setWordWrap(true);
		body->addWidget(quote);
	}

	if (flag(message, "deleted")) {
		auto *gone = plain(tr("Message deleted"));
		quiet(gone);
		body->addWidget(gone);
	} else {
		const QJsonObject picture = message.value(QLatin1String("picture")).toObject();
		if (!picture.isEmpty()) {
			const bool sticker = field(message, "kind") == QLatin1String("sticker");
			body->addWidget(new PictureLabel(pictures, picture, sticker ? 128 : 260), 0, Qt::AlignLeft);
		}
		const QString text = field(message, "text");
		if (!text.isEmpty()) {
			auto *said = new QLabel;
			said->setTextFormat(Qt::RichText);
			said->setText(richText(text));
			said->setWordWrap(true);
			said->setTextInteractionFlags(Qt::TextSelectableByMouse | Qt::LinksAccessibleByMouse);
			said->setContextMenuPolicy(Qt::NoContextMenu);
			connect(said, &QLabel::linkActivated, this,
					[this](const QString &address) { openLink(window(), address); });
			connect(said, &QLabel::linkHovered, this, [](const QString &address) {
				if (!address.isEmpty()) {
					QToolTip::showText(QCursor::pos(), address.toHtmlEscaped());
				}
			});
			body->addWidget(said);
		}
	}

	const QJsonArray reactions = message.value(QLatin1String("reactions")).toArray();
	if (!reactions.isEmpty()) {
		auto *strip = new QHBoxLayout;
		for (const QJsonValue &value : reactions) {
			const QJsonObject reaction = value.toObject();
			const QString mark         = field(reaction, "emoji");
			const bool mine            = flag(reaction, "mine");
			auto *button               = new QPushButton(mark + QLatin1Char(' ')
														 + QString::number(reaction.value(QLatin1String("count")).toInt()));
			button->setCheckable(true);
			button->setChecked(mine);
			button->setSizePolicy(QSizePolicy::Fixed, QSizePolicy::Fixed);
			QStringList names;
			for (const QJsonValue &who : reaction.value(QLatin1String("names")).toArray()) {
				names << who.toString().toHtmlEscaped();
			}
			button->setToolTip(names.join(QLatin1String(", ")));
			connect(button, &QPushButton::clicked, this,
					[this, mark, mine]() { emit reactWanted(row(), mark, !mine); });
			strip->addWidget(button);
		}
		strip->addStretch(1);
		body->addLayout(strip);
	}

	if (flag(message, "mentions_me")) {
		setFrameShape(QFrame::Box);
		setForegroundRole(QPalette::Highlight);
	}
	setContextMenuPolicy(Qt::CustomContextMenu);
	connect(this, &QWidget::customContextMenuRequested, this, &MessageWidget::menu);
	connect(more, &QToolButton::clicked, this,
			[this, more]() { menu(mapFromGlobal(more->mapToGlobal(QPoint(0, more->height())))); });
}

qint64 MessageWidget::row() const {
	return static_cast< qint64 >(m_message.value(QLatin1String("row")).toDouble());
}

bool MessageWidget::before(const QJsonObject &other) const {
	const auto key = [](const QJsonObject &m) {
		return std::make_tuple(m.value(QLatin1String("sent")).toDouble(), m.value(QLatin1String("row")).toDouble());
	};
	return key(m_message) < key(other);
}

void MessageWidget::menu(const QPoint &where) {
	if (flag(m_message, "deleted")) {
		return;
	}
	QMenu menu(this);
	const bool sent = !field(m_message, "id").isEmpty();
	QAction *reply  = menu.addAction(tr("Reply"));
	reply->setEnabled(sent);
	QMenu *react = menu.addMenu(tr("React"));
	react->setEnabled(sent);
	for (const char *mark : REACTIONS) {
		react->addAction(emoji(mark));
	}
	QAction *copy = menu.addAction(tr("Copy text"));
	copy->setEnabled(!field(m_message, "text").isEmpty());
	QAction *edit   = nullptr;
	QAction *remove = nullptr;
	if (flag(m_message, "mine") && field(m_message, "kind") != QLatin1String("sticker")) {
		edit = menu.addAction(tr("Edit"));
	}
	if (flag(m_message, "can_delete")) {
		remove = menu.addAction(tr("Delete"));
	}
	// The message may change while the menu is open: act on a copy.
	const QJsonObject message = m_message;
	const QPointF at          = mapToGlobal(where);
	QAction *chosen           = menu.exec(at.toPoint());
	if (!chosen) {
		return;
	}
	if (chosen == reply) {
		emit replyWanted(message);
	} else if (chosen == copy) {
		QGuiApplication::clipboard()->setText(field(message, "text"));
	} else if (chosen == edit) {
		emit editWanted(message);
	} else if (chosen == remove) {
		emit deleteWanted(message);
	} else {
		emit reactWanted(static_cast< qint64 >(message.value(QLatin1String("row")).toDouble()), chosen->text(), true);
	}
}

Input::Input(QWidget *parent) : QPlainTextEdit(parent) {
	setTabChangesFocus(false);
	setPlaceholderText(tr("Type a message and press Enter"));
	setFixedHeight(fontMetrics().lineSpacing() * 3 + 12);
}

bool Input::completeName() {
	QTextCursor cursor = textCursor();
	const QString upTo = toPlainText().left(cursor.position());
	const int at       = static_cast< int >(upTo.lastIndexOf(QLatin1Char('@')));
	if (at < 0) {
		return false;
	}
	const QString start = upTo.mid(at + 1);
	for (const QString &name : m_names) {
		if (name.startsWith(start, Qt::CaseInsensitive)) {
			cursor.setPosition(at + 1);
			cursor.setPosition(static_cast< int >(upTo.size()), QTextCursor::KeepAnchor);
			cursor.insertText(name + QLatin1Char(' '));
			return true;
		}
	}
	return false;
}

void Input::keyPressEvent(QKeyEvent *event) {
	if ((event->key() == Qt::Key_Return || event->key() == Qt::Key_Enter)
		&& !(event->modifiers() & Qt::ShiftModifier)) {
		emit send();
		return;
	}
	if (event->key() == Qt::Key_Escape) {
		emit escaped();
		return;
	}
	if (event->key() == Qt::Key_Tab && completeName()) {
		return;
	}
	QPlainTextEdit::keyPressEvent(event);
}

Offered offeredPictures(const QMimeData *source) {
	Offered found;
	static const QStringList kinds{ QStringLiteral("png"),  QStringLiteral("apng"), QStringLiteral("jpg"),
									QStringLiteral("jpeg"), QStringLiteral("gif"),  QStringLiteral("webp") };
	// Files copied or dragged from a folder. Nothing is fetched from a web
	// address.
	for (const QUrl &url : source->urls()) {
		if (url.isLocalFile() && kinds.contains(QFileInfo(url.toLocalFile()).suffix().toLower())) {
			found.files << url.toLocalFile();
		}
	}
	if (!found.files.isEmpty()) {
		return found;
	}
	for (const char *format :
		 { "image/gif", "image/apng", "image/webp", "application/x-qt-windows-mime;value=\"GIF\"" }) {
		if (source->hasFormat(QLatin1String(format))) {
			found.data = source->data(QLatin1String(format));
			if (!found.data.isEmpty()) {
				return found;
			}
		}
	}
	const QString html = source->hasHtml() ? source->html() : QString();
	// A picture written into the web page itself.
	static const QRegularExpression inside(
		QStringLiteral("<img[^>]+src=[\"']data:image/(?:gif|apng|webp);base64,([A-Za-z0-9+/=]+)"),
		QRegularExpression::CaseInsensitiveOption);
	const QRegularExpressionMatch match = inside.match(html);
	if (match.hasMatch()) {
		found.data = QByteArray::fromBase64(match.captured(1).toLatin1());
		return found;
	}
	if (source->hasImage()) {
		found.image = qvariant_cast< QImage >(source->imageData());
		static const QRegularExpression animated(QStringLiteral("\\.(?:gif|apng)\\b"),
												 QRegularExpression::CaseInsensitiveOption);
		found.stillOfAnimation = animated.match(html).hasMatch() || animated.match(source->text()).hasMatch();
	}
	return found;
}

bool acceptPictures(QDropEvent *event) {
	if (offeredPictures(event->mimeData()).empty()) {
		return false;
	}
	event->setDropAction(Qt::CopyAction);
	event->accept();
	return true;
}

void Input::dragEnterEvent(QDragEnterEvent *event) {
	if (!acceptPictures(event)) {
		QPlainTextEdit::dragEnterEvent(event);
	}
}

void Input::dragMoveEvent(QDragMoveEvent *event) {
	if (!acceptPictures(event)) {
		QPlainTextEdit::dragMoveEvent(event);
	}
}

void Input::dropEvent(QDropEvent *event) {
	if (!acceptPictures(event)) {
		QPlainTextEdit::dropEvent(event);
		return;
	}
	emit offered(offeredPictures(event->mimeData()));
}

bool Input::canInsertFromMimeData(const QMimeData *source) const {
	return !offeredPictures(source).empty() || QPlainTextEdit::canInsertFromMimeData(source);
}

void Input::insertFromMimeData(const QMimeData *source) {
	const Offered pictures = offeredPictures(source);
	if (!pictures.empty()) {
		emit offered(pictures);
		return;
	}
	QPlainTextEdit::insertFromMimeData(source);
}

namespace {
	struct BuiltIn {
		const char *word;
		const char *mark;
		QRgb colour;
	};

	const BuiltIn BUILT_IN[] = {
		{ "GG", "★", 0xff2e9e5b },     { "NICE!", "✔", 0xff2f7fd1 }, { "LOL", "☺", 0xffe08a1e },
		{ "BRB", "⌛", 0xff7b5cc4 },   { "OH NO", "✖", 0xffc9404a }, { "LOVE IT", "♥", 0xffd6468c },
		{ "READY?", "⚑", 0xff1f9ea8 }, { "NIGHT", "☾", 0xff3b4a8c },
	};
} // namespace

int builtInStickers() {
	return static_cast< int >(sizeof(BUILT_IN) / sizeof(BUILT_IN[0]));
}

QImage builtInSticker(int number) {
	const BuiltIn &sticker = BUILT_IN[qBound(0, number, builtInStickers() - 1)];
	QImage image(256, 256, QImage::Format_ARGB32_Premultiplied);
	image.fill(Qt::transparent);
	QPainter painter(&image);
	painter.setRenderHint(QPainter::Antialiasing);
	painter.translate(128, 128);
	painter.rotate(number % 2 == 0 ? -6 : 6);
	QPainterPath badge;
	badge.addRoundedRect(-112, -100, 224, 200, 46, 46);
	painter.fillPath(badge, QColor::fromRgb(sticker.colour));
	painter.setPen(QPen(Qt::white, 10));
	painter.drawPath(badge);
	QFont font = painter.font();
	font.setBold(true);
	font.setPixelSize(84);
	painter.setFont(font);
	painter.drawText(QRect(-112, -92, 224, 110), Qt::AlignCenter, QString::fromUtf8(sticker.mark));
	const QString word = QString::fromLatin1(sticker.word);
	font.setPixelSize(word.size() > 5 ? 40 : 54);
	painter.setFont(font);
	painter.drawText(QRect(-112, 14, 224, 70), Qt::AlignCenter, word);
	return image;
}

QString pickEmoji(QWidget *anchor) {
	QDialog popup(anchor, Qt::Popup);
	auto *grid = new QGridLayout(&popup);
	grid->setSpacing(1);
	// A quarter larger than the rest of the text. By style sheet, because the
	// theme's own sheet sets the size of everything and setFont() loses to it.
	popup.ensurePolished();
	popup.setStyleSheet(
		QString::fromLatin1("QToolButton { font-size: %1pt; }").arg(popup.fontInfo().pointSizeF() * 1.25));
	QString chosen;
	const QStringList all = QString::fromUtf8(EMOJI).split(QLatin1Char(' '), Qt::SkipEmptyParts);
	constexpr int columns = 14;
	for (int i = 0; i < all.size(); ++i) {
		auto *button = new QToolButton;
		button->setText(all[i]);
		button->setAutoRaise(true);
		QObject::connect(button, &QToolButton::clicked, &popup, [&popup, &chosen, mark = all[i]]() {
			chosen = mark;
			popup.accept();
		});
		grid->addWidget(button, i / columns, i % columns);
	}
	popup.adjustSize();
	popup.move(anchor->mapToGlobal(QPoint(0, -popup.height())));
	popup.exec();
	return chosen;
}

} // namespace Mumopolis
