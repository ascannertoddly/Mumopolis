// MUMOPOLIS: new file.
#include "Chats.h"

#include "ChatDialogs.h"
#include "Controller.h"

#include "MainWindow.h"
#include "ServerHandler.h"
#include "widgets/TrayIcon.h"
#include "Global.h"

#include <QtCore/QBuffer>
#include <QtCore/QFileInfo>
#include <QtCore/QSettings>
#include <QtGui/QCloseEvent>
#include <QtGui/QDropEvent>
#include <QtWidgets/QApplication>
#include <QtWidgets/QDockWidget>
#include <QtWidgets/QFileDialog>
#include <QtWidgets/QHBoxLayout>
#include <QtWidgets/QInputDialog>
#include <QtWidgets/QLabel>
#include <QtWidgets/QListWidget>
#include <QtWidgets/QMenu>
#include <QtWidgets/QMenuBar>
#include <QtWidgets/QMessageBox>
#include <QtWidgets/QPushButton>
#include <QtWidgets/QScrollArea>
#include <QtWidgets/QScrollBar>
#include <QtWidgets/QSplitter>
#include <QtWidgets/QToolButton>
#include <QtWidgets/QVBoxLayout>

namespace Mumopolis {

namespace {
	constexpr int MAX_TEXT = 5000;

	const char *const PICTURE_FILES = "*.png *.apng *.jpg *.jpeg *.gif *.webp";

	QString field(const QJsonObject &object, const char *name) {
		return object.value(QLatin1String(name)).toString();
	}

	qint64 number(const QJsonObject &object, const char *name) {
		return static_cast< qint64 >(object.value(QLatin1String(name)).toDouble());
	}

	bool flag(const QJsonObject &object, const char *name) {
		return object.value(QLatin1String(name)).toBool();
	}

	/// A yes-or-no question whose names are shown as they are (SEC-11).
	bool confirmed(QWidget *parent, const QString &title, const QString &question) {
		QMessageBox box(QMessageBox::Question, title, question, QMessageBox::Yes | QMessageBox::No, parent);
		box.setTextFormat(Qt::PlainText);
		return box.exec() == QMessageBox::Yes;
	}

	QJsonValue row(qint64 value) {
		return QJsonValue(static_cast< double >(value));
	}
} // namespace

Chats::Chats(Controller *controller, MainWindow *window)
	: QWidget(window), m_controller(controller), m_window(window), m_title(new QLabel), m_scroll(new QScrollArea),
	  m_messages(new QVBoxLayout), m_older(new QPushButton(tr("Show older messages"))), m_answering(new QWidget),
	  m_answeringText(new QLabel), m_input(new Input), m_list(new QListWidget), m_emoji(new QToolButton),
	  m_sticker(new QToolButton), m_attach(new QToolButton), m_send(new QPushButton(tr("Send"))) {
	auto *outer    = new QHBoxLayout(this);
	auto *splitter = new QSplitter(Qt::Horizontal);
	outer->setContentsMargins(0, 0, 0, 0);
	outer->addWidget(splitter);

	auto *left   = new QWidget;
	auto *layout = new QVBoxLayout(left);
	QFont bold   = m_title->font();
	bold.setBold(true);
	m_title->setFont(bold);
	m_title->setTextFormat(Qt::PlainText);
	layout->addWidget(m_title);

	auto *body   = new QWidget;
	m_body       = body;
	auto *column = new QVBoxLayout(body);
	m_older->hide();
	column->addWidget(m_older);
	column->addLayout(m_messages);
	column->addStretch(1);
	m_scroll->setWidget(body);
	m_scroll->setWidgetResizable(true);
	m_scroll->setHorizontalScrollBarPolicy(Qt::ScrollBarAlwaysOff);
	// A scroll area takes drops for itself; these belong to the chat.
	m_scroll->viewport()->setAcceptDrops(false);
	layout->addWidget(m_scroll, 1);

	auto *answering = new QHBoxLayout(m_answering);
	answering->setContentsMargins(0, 0, 0, 0);
	m_answeringText->setTextFormat(Qt::PlainText);
	m_answeringText->setWordWrap(true);
	answering->addWidget(m_answeringText, 1);
	auto *stop = new QToolButton;
	stop->setText(QString::fromUtf8("✕"));
	stop->setToolTip(tr("Cancel"));
	answering->addWidget(stop);
	m_answering->hide();
	layout->addWidget(m_answering);

	layout->addWidget(m_input);
	auto *tools = new QHBoxLayout;
	m_emoji->setText(QString::fromUtf8("🙂"));
	m_emoji->setToolTip(tr("Emoji"));
	m_sticker->setText(tr("Stickers"));
	m_attach->setText(tr("Picture…"));
	tools->addWidget(m_emoji);
	tools->addWidget(m_sticker);
	tools->addWidget(m_attach);
	tools->addStretch(1);
	tools->addWidget(m_send);
	layout->addLayout(tools);
	splitter->addWidget(left);

	// UI-1: the conversations are listed on the right.
	auto *right = new QWidget;
	auto *side  = new QVBoxLayout(right);
	auto *add   = new QToolButton;
	add->setText(tr("New…"));
	add->setPopupMode(QToolButton::InstantPopup);
	auto *addMenu = new QMenu(add);
	connect(addMenu->addAction(tr("Channel…")), &QAction::triggered, this, &Chats::newChannel);
	connect(addMenu->addAction(tr("Private chat…")), &QAction::triggered, this, &Chats::newPrivateChat);
	connect(addMenu->addAction(tr("Direct message…")), &QAction::triggered, this, &Chats::newDirect);
	add->setMenu(addMenu);
	side->addWidget(add);
	m_list->setContextMenuPolicy(Qt::CustomContextMenu);
	side->addWidget(m_list, 1);
	splitter->addWidget(right);
	splitter->setStretchFactor(0, 1);
	splitter->setStretchFactor(1, 0);
	splitter->setChildrenCollapsible(false);
	splitter->setSizes({ 500, 160 });

	m_dock = new QDockWidget(tr("Chats"), window);
	m_dock->setObjectName(QLatin1String("qdwMumopolisChats"));
	m_dock->setFeatures(QDockWidget::DockWidgetMovable | QDockWidget::DockWidgetClosable);
	m_dock->setMinimumWidth(500);
	m_dock->setWidget(this);
	window->addDockWidget(Qt::RightDockWidgetArea, m_dock);

	buildMenu();

	connect(&m_pictures, &Pictures::wanted, this,
			[this](const QString &id) { command("picture", { { QLatin1String("id"), id } }); });
	connect(m_list, &QListWidget::itemClicked, this, [this](QListWidgetItem *item) {
		// The headings are clicked too, and are no conversation.
		const QString id = item->data(Qt::UserRole).toString();
		if (!id.isEmpty()) {
			select(id);
		}
	});
	connect(m_list, &QListWidget::customContextMenuRequested, this, &Chats::listMenu);
	connect(m_older, &QPushButton::clicked, this, [this]() {
		for (int i = 0; i < m_messages->count(); ++i) {
			if (auto *first = qobject_cast< MessageWidget * >(m_messages->itemAt(i)->widget())) {
				command("messages", { { QLatin1String("conversation"), m_current },
									  { QLatin1String("before"), row(first->row()) } });
				return;
			}
		}
	});
	connect(m_input, &Input::send, this, &Chats::send);
	connect(m_send, &QPushButton::clicked, this, &Chats::send);
	connect(m_input, &Input::escaped, this, &Chats::cancelAnswer);
	connect(stop, &QToolButton::clicked, this, &Chats::cancelAnswer);
	connect(m_input, &Input::offered, this, &Chats::offer);
	setAcceptDrops(true);
	// The window of its own is not owned by the main one, so it is put away
	// here when the app is closed.
	connect(qApp, &QCoreApplication::aboutToQuit, this, &Chats::closeSeparate);
	connect(m_attach, &QToolButton::clicked, this, &Chats::attach);
	connect(m_sticker, &QToolButton::clicked, this, &Chats::stickers);
	connect(m_emoji, &QToolButton::clicked, this, [this]() {
		const QString mark = pickEmoji(m_emoji);
		if (!mark.isEmpty()) {
			m_input->insertPlainText(mark);
			m_input->setFocus();
		}
	});
	// Follow the newest message while the person is at the bottom.
	connect(m_scroll->verticalScrollBar(), &QScrollBar::rangeChanged, this, [this](int, int most) {
		QScrollBar *bar = m_scroll->verticalScrollBar();
		if (bar->property("follow").toBool()) {
			bar->setValue(most);
		}
	});
	connect(m_scroll->verticalScrollBar(), &QScrollBar::valueChanged, this, [this](int value) {
		QScrollBar *bar = m_scroll->verticalScrollBar();
		bar->setProperty("follow", value >= bar->maximum() - 4);
	});
	m_announce.setSingleShot(true);
	m_announce.setInterval(1500);
	connect(&m_announce, &QTimer::timeout, this, &Chats::notify);
	connect(qApp, &QApplication::focusChanged, this, [this]() { markRead(); });
	applyTextSize();
	clear();
}

void Chats::buildMenu() {
	auto *menu = new QMenu(tr("C&hats"), m_window);
	menu->setObjectName(QLatin1String("qmMumopolisChats"));
	connect(menu->addAction(tr("Show chats")), &QAction::triggered, this, &Chats::reveal);
	m_separateChats = menu->addAction(tr("Pop out chats"));
	m_separateChats->setCheckable(true);
	connect(m_separateChats, &QAction::toggled, this, &Chats::popOut);
	menu->addSeparator();
	m_newChannel = menu->addAction(tr("New channel…"));
	connect(m_newChannel, &QAction::triggered, this, &Chats::newChannel);
	connect(menu->addAction(tr("New private chat…")), &QAction::triggered, this, &Chats::newPrivateChat);
	connect(menu->addAction(tr("New direct message…")), &QAction::triggered, this, &Chats::newDirect);
	menu->addSeparator();
	connect(menu->addAction(tr("My picture…")), &QAction::triggered, this, &Chats::chooseAvatar);
	connect(menu->addAction(tr("Add a sticker…")), &QAction::triggered, this, &Chats::addSticker);
	connect(menu->addAction(tr("Chat settings…")), &QAction::triggered, this, &Chats::settings);
	m_window->menuBar()->addMenu(menu);
	// UI-2: restore the way the person last had it, once the window is up.
	if (QSettings().value(QLatin1String("mumopolis/separateChats"), false).toBool()) {
		QTimer::singleShot(0, this, [this]() { m_separateChats->setChecked(true); });
	}
}

void Chats::popOut(bool out) {
	QSettings().setValue(QLatin1String("mumopolis/separateChats"), out);
	if (out && !m_separate) {
		// No parent: a window owned by the main one stays on top of it.
		m_separate = new QWidget(nullptr, Qt::Window);
		m_separate->setWindowIcon(m_window->windowIcon());
		m_separate->setWindowTitle(tr("Mumopolis chats"));
		auto *layout = new QVBoxLayout(m_separate);
		m_dock->setWidget(nullptr);
		layout->addWidget(this);
		show();
		m_dock->hide();
		const QByteArray place = QSettings().value(QLatin1String("mumopolis/chatWindow")).toByteArray();
		if (place.isEmpty() || !m_separate->restoreGeometry(place)) {
			m_separate->resize(760, 600);
		}
		m_separate->installEventFilter(this);
		m_separate->show();
	} else if (!out && m_separate) {
		closeSeparate();
		m_dock->show();
	}
}

void Chats::closeSeparate() {
	if (!m_separate) {
		return;
	}
	QSettings().setValue(QLatin1String("mumopolis/chatWindow"), m_separate->saveGeometry());
	m_dock->setWidget(this);
	m_separate->deleteLater();
	m_separate = nullptr;
}

bool Chats::eventFilter(QObject *watched, QEvent *event) {
	// Closing the separate window only hides it; the menu opens it again.
	if (watched == m_separate && event->type() == QEvent::Close) {
		QSettings().setValue(QLatin1String("mumopolis/chatWindow"), m_separate->saveGeometry());
	}
	return QWidget::eventFilter(watched, event);
}

void Chats::reveal() {
	if (m_separate) {
		m_separate->show();
		m_separate->raise();
		m_separate->activateWindow();
	} else {
		m_dock->show();
		m_dock->raise();
		m_window->activateWindow();
	}
	m_input->setFocus();
	markRead();
}

void Chats::command(const char *name, QJsonObject rest) {
	rest.insert(QLatin1String("cmd"), QLatin1String(name));
	m_controller->send(rest);
}

void Chats::handle(const QString &kind, const QJsonObject &event) {
	if (kind == QLatin1String("group")) {
		setGroup(event);
	} else if (kind == QLatin1String("groups")) {
		if (field(event, "open") != m_group) {
			clear();
		}
	} else if (kind == QLatin1String("conversations")) {
		setConversations(event);
	} else if (kind == QLatin1String("messages")) {
		setMessages(event);
	} else if (kind == QLatin1String("message")) {
		const QJsonObject message = event.value(QLatin1String("message")).toObject();
		const bool here           = field(message, "conversation") == m_current;
		if (here) {
			putMessage(message);
		}
		if (flag(event, "new")) {
			if (here && looking()) {
				markRead();
			} else {
				m_unannounced << message;
				if (!m_announce.isActive()) {
					m_announce.start();
				}
			}
		}
	} else if (kind == QLatin1String("message_gone")) {
		removeMessage(number(event, "row"));
	} else if (kind == QLatin1String("opened")) {
		reveal();
		select(field(event, "conversation"));
	} else if (kind == QLatin1String("picture_data")) {
		m_pictures.store(field(event, "id"), QByteArray::fromBase64(field(event, "data").toLatin1()));
	} else if (kind == QLatin1String("picture_ready")) {
		m_pictures.ready(field(event, "id"));
	} else if (kind == QLatin1String("stickers")) {
		m_stickers = event.value(QLatin1String("stickers")).toArray();
	} else if (kind == QLatin1String("avatars")) {
		QHash< QString, QJsonObject > avatars;
		for (const QJsonValue &value : event.value(QLatin1String("people")).toArray()) {
			const QJsonObject entry = value.toObject();
			avatars.insert(field(entry, "person"), entry.value(QLatin1String("picture")).toObject());
		}
		if (avatars != m_avatars) {
			m_avatars = avatars;
			rebuild();
		}
	} else if (kind == QLatin1String("my_avatar")) {
		m_myAvatar        = field(event, "data");
		m_avatarThisGroup = flag(event, "this_group");
		voiceJoined();
	}
}

void Chats::voiceJoined() {
	if (Global::get().uiSession == 0 || !Global::get().sh) {
		return;
	}
	// One the person never chose here is left alone.
	if (m_myAvatar.isEmpty() && !m_avatarOnVoice) {
		return;
	}
	m_avatarOnVoice = !m_myAvatar.isEmpty();
	Global::get().sh->setUserTexture(Global::get().uiSession, QByteArray::fromBase64(m_myAvatar.toLatin1()));
}

void Chats::setGroup(const QJsonObject &group) {
	const QString id = field(group, "group");
	if (id != m_group) {
		clear();
		m_group   = id;
		m_current = QSettings().value(QLatin1String("mumopolis/chat/") + id).toString();
	}
	m_me = field(group, "me");
	m_members.clear();
	QStringList names;
	for (const QJsonValue &value : group.value(QLatin1String("members")).toArray()) {
		const QJsonObject member = value.toObject();
		m_members.insert(field(member, "person"), field(member, "name"));
		if (field(member, "person") != m_me) {
			names << field(member, "name");
		}
	}
	m_input->setNames(names);
}

void Chats::clear() {
	m_group.clear();
	m_me.clear();
	m_members.clear();
	m_conversations = {};
	m_settings      = {};
	m_stickers      = {};
	m_avatars.clear();
	m_current.clear();
	m_myAvatar.clear();
	m_unannounced.clear();
	m_pictures.clear();
	m_list->clear();
	clearMessages();
	cancelAnswer();
	m_input->clear();
	m_title->setText(tr("Join or create a group to chat."));
	for (QWidget *widget :
		 { static_cast< QWidget * >(m_input), static_cast< QWidget * >(m_send), static_cast< QWidget * >(m_emoji),
		   static_cast< QWidget * >(m_sticker), static_cast< QWidget * >(m_attach) }) {
		widget->setEnabled(false);
	}
}

QJsonObject Chats::conversation(const QString &id) const {
	for (const QJsonValue &value : m_conversations) {
		if (field(value.toObject(), "conversation") == id) {
			return value.toObject();
		}
	}
	return {};
}

QJsonObject Chats::avatarOf(const QString &person) const {
	return m_avatars.value(person);
}

void Chats::setConversations(const QJsonObject &event) {
	m_conversations = event.value(QLatin1String("conversations")).toArray();
	m_settings      = event.value(QLatin1String("settings")).toObject();
	m_newChannel->setEnabled(flag(m_settings, "may_make_channels"));
	if (conversation(m_current).isEmpty()) {
		// Start with "general", which every group has.
		const QString first =
			m_conversations.isEmpty() ? QString() : field(m_conversations.first().toObject(), "conversation");
		m_current.clear();
		if (!first.isEmpty()) {
			select(first);
		}
	} else if (m_messages->count() == 0 && !m_input->isEnabled()) {
		select(m_current);
	}
	showList();
	markRead();
}

void Chats::showList() {
	m_list->clear();
	QString section;
	int unread = 0;
	for (const QJsonValue &value : m_conversations) {
		const QJsonObject entry = value.toObject();
		const QString kind      = field(entry, "kind");
		if (kind != section) {
			section       = kind;
			auto *heading = new QListWidgetItem(kind == QLatin1String("channel")   ? tr("Channels")
												: kind == QLatin1String("private") ? tr("Private chats")
																				   : tr("Direct messages"),
												m_list);
			heading->setFlags(Qt::NoItemFlags);
		}
		QString label = field(entry, "name");
		if (kind == QLatin1String("channel")) {
			label.prepend(QLatin1String("# "));
		}
		const int count = static_cast< int >(number(entry, "unread"));
		unread += count;
		if (count > 0) {
			label += QString::fromLatin1("  (%1%2)")
						 .arg(number(entry, "mentions") > 0 ? QLatin1String("@ ") : QLatin1String(""))
						 .arg(count);
		}
		auto *item = new QListWidgetItem(label, m_list);
		item->setData(Qt::UserRole, field(entry, "conversation"));
		if (count > 0) {
			QFont font = item->font();
			font.setBold(true);
			item->setFont(font);
		}
		if (field(entry, "conversation") == m_current) {
			m_list->setCurrentItem(item);
		}
	}
	const QString title = unread > 0 ? tr("Chats (%1)").arg(unread) : tr("Chats");
	m_dock->setWindowTitle(title);
	if (m_separate) {
		m_separate->setWindowTitle(tr("Mumopolis") + QLatin1String(" - ") + title);
	}
}

void Chats::select(const QString &id) {
	const QJsonObject entry = conversation(id);
	m_current               = id;
	QSettings().setValue(QLatin1String("mumopolis/chat/") + m_group, id);
	clearMessages();
	cancelAnswer();
	const QString kind = field(entry, "kind");
	if (kind == QLatin1String("channel")) {
		m_title->setText(QLatin1String("# ") + field(entry, "name"));
	} else if (kind == QLatin1String("private")) {
		QStringList names;
		for (const QJsonValue &person : entry.value(QLatin1String("members")).toArray()) {
			names << m_members.value(person.toString(), tr("someone who left"));
		}
		m_title->setText(field(entry, "name") + QLatin1String(": ") + names.join(QLatin1String(", ")));
	} else {
		m_title->setText(field(entry, "name"));
	}
	for (QWidget *widget :
		 { static_cast< QWidget * >(m_input), static_cast< QWidget * >(m_send), static_cast< QWidget * >(m_emoji),
		   static_cast< QWidget * >(m_sticker), static_cast< QWidget * >(m_attach) }) {
		widget->setEnabled(true);
	}
	m_scroll->verticalScrollBar()->setProperty("follow", true);
	command("messages", { { QLatin1String("conversation"), id } });
	showList();
	markRead();
}

bool Chats::looking() const {
	return isVisible() && window()->isActiveWindow();
}

void Chats::markRead() {
	if (!looking() || m_current.isEmpty() || number(conversation(m_current), "unread") == 0) {
		return;
	}
	command("mark_read", { { QLatin1String("conversation"), m_current } });
}

void Chats::clearMessages() {
	while (QLayoutItem *item = m_messages->takeAt(0)) {
		if (item->widget()) {
			item->widget()->hide();
			item->widget()->deleteLater();
		}
		delete item;
	}
	m_older->hide();
}

MessageWidget *Chats::widgetFor(const QJsonObject &message) {
	const bool inChannel = field(message, "conversation").startsWith(QLatin1String("c:"));
	auto *widget         = new MessageWidget(&m_pictures, message, avatarOf(field(message, "from")), inChannel);
	connect(widget, &MessageWidget::replyWanted, this, [this](const QJsonObject &answered) {
		cancelAnswer();
		m_replyTo = number(answered, "row");
		m_answeringText->setText(
			tr("Replying to %1: %2").arg(field(answered, "name"), field(answered, "text").left(80)));
		m_answering->show();
		m_input->setFocus();
	});
	connect(widget, &MessageWidget::editWanted, this, [this](const QJsonObject &edited) {
		cancelAnswer();
		m_editing = number(edited, "row");
		m_answeringText->setText(tr("Changing your message"));
		m_answering->show();
		m_input->setPlainText(field(edited, "text"));
		m_input->setFocus();
	});
	connect(widget, &MessageWidget::deleteWanted, this, [this](const QJsonObject &doomed) {
		const qint64 at = number(doomed, "row");
		if (confirmed(window(), tr("Delete message"), tr("Delete this message for everyone?"))) {
			command("delete", { { QLatin1String("row"), row(at) } });
		}
	});
	connect(widget, &MessageWidget::reactWanted, this, [this](qint64 at, const QString &mark, bool on) {
		command("react",
				{ { QLatin1String("row"), row(at) }, { QLatin1String("emoji"), mark }, { QLatin1String("on"), on } });
	});
	return widget;
}

void Chats::setMessages(const QJsonObject &event) {
	if (field(event, "conversation") != m_current) {
		return;
	}
	const bool older = !event.value(QLatin1String("before")).isNull();
	if (!older) {
		clearMessages();
	}
	// Older ones go above those shown, in the order given.
	int at = 0;
	for (const QJsonValue &value : event.value(QLatin1String("messages")).toArray()) {
		if (older) {
			m_messages->insertWidget(at++, widgetFor(value.toObject()));
		} else {
			putMessage(value.toObject());
		}
	}
	m_older->setVisible(flag(event, "more"));
}

void Chats::putMessage(const QJsonObject &message) {
	const qint64 wanted = number(message, "row");
	int position        = -1;
	for (int i = 0; i < m_messages->count(); ++i) {
		auto *shown = qobject_cast< MessageWidget * >(m_messages->itemAt(i)->widget());
		if (!shown) {
			continue;
		}
		if (shown->row() == wanted) {
			m_messages->insertWidget(i, widgetFor(message));
			m_messages->removeWidget(shown);
			shown->hide();
			shown->deleteLater();
			return;
		}
		if (position < 0 && !shown->before(message)) {
			position = i;
		}
	}
	m_messages->insertWidget(position < 0 ? m_messages->count() : position, widgetFor(message));
}

void Chats::removeMessage(qint64 at) {
	for (int i = 0; i < m_messages->count(); ++i) {
		auto *shown = qobject_cast< MessageWidget * >(m_messages->itemAt(i)->widget());
		if (shown && shown->row() == at) {
			m_messages->removeWidget(shown);
			shown->hide();
			shown->deleteLater();
			return;
		}
	}
}

/// Draw the shown messages again, as after someone's picture changes.
void Chats::rebuild() {
	QList< QJsonObject > shown;
	for (int i = 0; i < m_messages->count(); ++i) {
		if (auto *widget = qobject_cast< MessageWidget * >(m_messages->itemAt(i)->widget())) {
			shown << widget->message();
		}
	}
	for (const QJsonObject &message : shown) {
		putMessage(message);
	}
}

void Chats::cancelAnswer() {
	if (m_editing != 0) {
		m_input->clear();
	}
	m_replyTo = 0;
	m_editing = 0;
	m_answering->hide();
}

void Chats::send() {
	const QString text = m_input->toPlainText().trimmed();
	if (text.isEmpty() || m_current.isEmpty()) {
		return;
	}
	if (text.size() > MAX_TEXT) {
		QMessageBox::information(window(), tr("Too long"), tr("A message can be up to %1 characters.").arg(MAX_TEXT));
		return;
	}
	if (m_editing != 0) {
		command("edit", { { QLatin1String("row"), row(m_editing) }, { QLatin1String("text"), text } });
	} else {
		QJsonObject rest{ { QLatin1String("conversation"), m_current }, { QLatin1String("text"), text } };
		if (m_replyTo != 0) {
			rest.insert(QLatin1String("reply_to"), row(m_replyTo));
		}
		command("say", rest);
	}
	m_replyTo = 0;
	m_editing = 0;
	m_answering->hide();
	m_input->clear();
	m_scroll->verticalScrollBar()->setProperty("follow", true);
}

void Chats::attach() {
	const QString path = QFileDialog::getOpenFileName(window(), tr("Send a picture"), QString(),
													  tr("Pictures (%1)").arg(QLatin1String(PICTURE_FILES)));
	if (path.isEmpty() || m_current.isEmpty()) {
		return;
	}
	// What is typed goes with it.
	QJsonObject rest{ { QLatin1String("conversation"), m_current },
					  { QLatin1String("path"), path },
					  { QLatin1String("caption"), m_input->toPlainText().trimmed() } };
	if (m_replyTo != 0) {
		rest.insert(QLatin1String("reply_to"), row(m_replyTo));
	}
	command("send_picture", rest);
	m_input->clear();
	cancelAnswer();
}

void Chats::offer(const Offered &pictures) {
	if (m_current.isEmpty() || pictures.empty()) {
		return;
	}
	// Ask once the drop is over: the program it came from waits for that.
	const QString to = m_current;
	QTimer::singleShot(0, this, [this, pictures, to]() { sendOffered(pictures, to); });
}

void Chats::sendOffered(const Offered &pictures, const QString &conversation) {
	QString question = tr("Send the pasted picture?");
	if (pictures.files.size() == 1) {
		question = tr("Send \"%1\"?").arg(QFileInfo(pictures.files.first()).fileName());
	} else if (pictures.files.size() > 1) {
		QStringList names;
		for (const QString &path : pictures.files) {
			names << QFileInfo(path).fileName();
		}
		question =
			tr("Send these %1 pictures?").arg(names.size()) + QLatin1String("\n\n") + names.join(QLatin1Char('\n'));
	} else if (pictures.stillOfAnimation) {
		question += QLatin1String("\n\n")
					+ tr("Only a still picture was copied, so it will not move. To send the animation, save it as "
						 "a file and drag it here.");
	}
	if (!confirmed(window(), tr("Send a picture"), question)) {
		return;
	}
	QList< QJsonObject > sources;
	for (const QString &path : pictures.files) {
		sources << QJsonObject{ { QLatin1String("path"), path } };
	}
	if (sources.isEmpty()) {
		// Not called "data": Windows refuses a name that hides QWidget's.
		QByteArray bytes = pictures.data;
		if (bytes.isEmpty()) {
			QBuffer buffer(&bytes);
			buffer.open(QIODevice::WriteOnly);
			pictures.image.save(&buffer, "PNG");
		}
		sources << QJsonObject{ { QLatin1String("data"), QString::fromLatin1(bytes.toBase64()) } };
	}
	// What is typed, and the message being answered, go with the first.
	const bool here = conversation == m_current;
	for (int i = 0; i < sources.size(); ++i) {
		QJsonObject rest = sources[i];
		rest.insert(QLatin1String("conversation"), conversation);
		if (i == 0 && here) {
			rest.insert(QLatin1String("caption"), m_input->toPlainText().trimmed());
			if (m_replyTo != 0) {
				rest.insert(QLatin1String("reply_to"), row(m_replyTo));
			}
		}
		command("send_picture", rest);
	}
	if (here) {
		m_input->clear();
		cancelAnswer();
	}
}

void Chats::dragEnterEvent(QDragEnterEvent *event) {
	if (!m_current.isEmpty()) {
		acceptPictures(event);
	}
}

void Chats::dragMoveEvent(QDragMoveEvent *event) {
	if (!m_current.isEmpty()) {
		acceptPictures(event);
	}
}

void Chats::dropEvent(QDropEvent *event) {
	if (!m_current.isEmpty() && acceptPictures(event)) {
		offer(offeredPictures(event->mimeData()));
	}
}

void Chats::stickers() {
	const StickerChoice choice = pickSticker(m_sticker, &m_pictures, m_stickers, flag(m_settings, "custom_stickers"));
	if (m_current.isEmpty()) {
		return;
	}
	if (choice.add) {
		addSticker();
	} else if (!choice.remove.isEmpty()) {
		command("remove_sticker", { { QLatin1String("sticker"), choice.remove } });
	} else if (!choice.custom.isEmpty()) {
		command("send_sticker",
				{ { QLatin1String("conversation"), m_current }, { QLatin1String("sticker"), choice.custom } });
	} else if (choice.builtIn >= 0) {
		QByteArray png;
		QBuffer buffer(&png);
		buffer.open(QIODevice::WriteOnly);
		builtInSticker(choice.builtIn).save(&buffer, "PNG");
		command("send_sticker", { { QLatin1String("conversation"), m_current },
								  { QLatin1String("data"), QString::fromLatin1(png.toBase64()) } });
	}
}

void Chats::addSticker() {
	if (m_group.isEmpty()) {
		return;
	}
	if (!flag(m_settings, "custom_stickers")) {
		QMessageBox::information(window(), tr("Stickers"), tr("Custom stickers are turned off in this group."));
		return;
	}
	const QString path = QFileDialog::getOpenFileName(window(), tr("Add a sticker"), QString(),
													  tr("Pictures (%1)").arg(QLatin1String(PICTURE_FILES)));
	if (path.isEmpty()) {
		return;
	}
	bool ok = false;
	const QString name =
		QInputDialog::getText(window(), tr("Add a sticker"), tr("Name"), QLineEdit::Normal, QString(), &ok).trimmed();
	if (ok && !name.isEmpty()) {
		command("add_sticker", { { QLatin1String("name"), name }, { QLatin1String("path"), path } });
	}
}

void Chats::listMenu(const QPoint &where) {
	const QListWidgetItem *item = m_list->itemAt(where);
	if (!item) {
		return;
	}
	const QString id        = item->data(Qt::UserRole).toString();
	const QJsonObject entry = conversation(id);
	if (!flag(entry, "can_change")) {
		return;
	}
	QMenu menu(this);
	QAction *rename = menu.addAction(tr("Rename channel…"));
	QAction *remove = menu.addAction(tr("Delete channel…"));
	QAction *chosen = menu.exec(m_list->viewport()->mapToGlobal(where));
	if (chosen == rename) {
		bool ok            = false;
		const QString name = QInputDialog::getText(window(), tr("Rename channel"), tr("Name"), QLineEdit::Normal,
												   field(entry, "name"), &ok)
								 .trimmed();
		if (ok && !name.isEmpty()) {
			command("rename_channel", { { QLatin1String("conversation"), id }, { QLatin1String("name"), name } });
		}
	} else if (chosen == remove
			   && confirmed(window(), tr("Delete channel"),
							tr("Delete \"%1\" and its messages for everyone?").arg(field(entry, "name")))) {
		command("delete_channel", { { QLatin1String("conversation"), id } });
	}
}

void Chats::notify() {
	const QList< QJsonObject > arrived = m_unannounced;
	m_unannounced.clear();
	QSettings settings;
	if (arrived.isEmpty() || !settings.value(QLatin1String("mumopolis/notify"), true).toBool()) {
		return;
	}
	const QJsonObject last = arrived.last();
	QString title          = field(last, "name");
	const QJsonObject in   = conversation(field(last, "conversation"));
	if (field(in, "kind") == QLatin1String("channel")) {
		title = tr("%1 in #%2").arg(title, field(in, "name"));
	} else if (field(in, "kind") == QLatin1String("private")) {
		title = tr("%1 in %2").arg(title, field(in, "name"));
	}
	QString body;
	if (arrived.size() > 1) {
		body = tr("%1 new messages").arg(arrived.size());
	} else if (!settings.value(QLatin1String("mumopolis/notifyText"), true).toBool()) {
		body = tr("New message");
	} else if (!field(last, "text").isEmpty()) {
		body = field(last, "text").left(120);
	} else {
		body = field(last, "kind") == QLatin1String("sticker") ? tr("Sticker") : tr("Picture");
	}
	if (Global::get().trayIcon && QSystemTrayIcon::supportsMessages()) {
		// The system may read the text as markup.
		Global::get().trayIcon->showMessage(title.toHtmlEscaped(), body.toHtmlEscaped(), QSystemTrayIcon::Information);
	}
	QApplication::alert(m_separate && m_separate->isVisible() ? m_separate : static_cast< QWidget * >(m_window));
}

void Chats::newChannel() {
	if (!flag(m_settings, "may_make_channels")) {
		QMessageBox::information(window(), tr("New channel"),
								 tr("In this group only chosen people can make channels."));
		return;
	}
	bool ok = false;
	const QString name =
		QInputDialog::getText(window(), tr("New channel"), tr("Name"), QLineEdit::Normal, QString(), &ok).trimmed();
	if (ok && !name.isEmpty()) {
		command("create_channel", { { QLatin1String("name"), name } });
	}
}

void Chats::newPrivateChat() {
	if (m_group.isEmpty()) {
		return;
	}
	QHash< QString, QString > others = m_members;
	others.remove(m_me);
	QString name;
	const QStringList chosen = pickPeople(window(), tr("New private chat"), others, &name);
	if (!chosen.isEmpty() && !name.isEmpty()) {
		command("start_chat",
				{ { QLatin1String("name"), name }, { QLatin1String("people"), QJsonArray::fromStringList(chosen) } });
	}
}

void Chats::newDirect() {
	if (m_group.isEmpty()) {
		return;
	}
	QHash< QString, QString > others = m_members;
	others.remove(m_me);
	const QStringList chosen = pickPeople(window(), tr("New direct message"), others, nullptr);
	if (!chosen.isEmpty()) {
		command("direct", { { QLatin1String("person"), chosen.first() } });
	}
}

void Chats::chooseAvatar() {
	if (m_group.isEmpty()) {
		QMessageBox::information(window(), tr("My picture"), tr("Join or create a group first."));
		return;
	}
	const AvatarChoice choice = pickAvatar(window(), QByteArray::fromBase64(m_myAvatar.toLatin1()), m_avatarThisGroup);
	if (!choice.changed) {
		return;
	}
	QJsonObject rest{ { QLatin1String("this_group"), choice.thisGroup } };
	if (!choice.path.isEmpty()) {
		rest.insert(QLatin1String("path"), choice.path);
	}
	command("avatar", rest);
}

void Chats::removeAvatar() {
	command("avatar", { { QLatin1String("this_group"), m_avatarThisGroup } });
}

void Chats::applyTextSize() {
	// By style sheet: the theme's own sheet sets the size of everything, and
	// setFont() loses to it. Nothing is set for "Default".
	QString messages;
	QString typed;
	if (const int size = chatTextSize(); size > 0) {
		messages = QString::fromLatin1("QLabel, QPushButton { font-size: %1pt; }"
									   "QLabel[quiet=\"true\"] { font-size: %2pt; }")
					   .arg(size)
					   .arg(size * 0.85);
		typed = QString::fromLatin1("font-size: %1pt;").arg(size);
	}
	m_body->setStyleSheet(messages);
	m_input->setStyleSheet(typed);
	// Room for three lines.
	m_input->ensurePolished();
	m_input->setFixedHeight(m_input->fontMetrics().lineSpacing() * 3 + 12);
}

void Chats::settings() {
	if (m_group.isEmpty()) {
		QMessageBox::information(window(), tr("Chat settings"), tr("Join or create a group first."));
		return;
	}
	const int textSize                  = chatTextSize();
	const QList< QJsonObject > commands = chatSettings(window(), m_settings, m_members, m_me);
	for (const QJsonObject &change : commands) {
		m_controller->send(change);
	}
	if (chatTextSize() != textSize) {
		applyTextSize();
		rebuild();
	}
	// Whether pictures move may have changed.
	for (PictureLabel *picture : findChildren< PictureLabel * >()) {
		picture->refresh();
	}
}

} // namespace Mumopolis
