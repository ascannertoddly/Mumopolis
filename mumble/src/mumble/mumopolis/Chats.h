// MUMOPOLIS: new file. Permanent chat (spec 03, UI-1 to UI-3): the messages on
// the left, the list of conversations on the right, in the main window or in
// one of its own. Names and text are other people's, shown as plain text.
#ifndef MUMBLE_MUMBLE_MUMOPOLIS_CHATS_H_
#define MUMBLE_MUMBLE_MUMOPOLIS_CHATS_H_

#include "ChatWidgets.h"

#include <QtCore/QElapsedTimer>
#include <QtCore/QHash>
#include <QtCore/QJsonArray>
#include <QtCore/QJsonObject>
#include <QtCore/QTimer>
#include <QtWidgets/QWidget>

class MainWindow;
class QAction;
class QDockWidget;
class QLabel;
class QListWidget;
class QMenu;
class QPushButton;
class QScrollArea;
class QToolButton;
class QVBoxLayout;

namespace Mumopolis {

class Controller;

class Chats : public QWidget {
	Q_OBJECT
	Q_DISABLE_COPY(Chats)

public:
	Chats(Controller *controller, MainWindow *window);

	/// One event from the agent, of any kind; those about chat are acted on.
	void handle(const QString &kind, const QJsonObject &event);
	/// Forget everything on screen: no group is in view.
	void clear();
	/// Set this person's picture on the voice server we have just joined.
	void voiceJoined();
	/// Bring the chat into view, wherever it is.
	void reveal();
	/// Choose, change or remove this person's picture (CHT-12).
	void chooseAvatar();
	void removeAvatar();

protected:
	bool eventFilter(QObject *watched, QEvent *event) override;
	// Pictures dropped anywhere on the chat.
	void dragEnterEvent(QDragEnterEvent *event) override;
	void dragMoveEvent(QDragMoveEvent *event) override;
	void dropEvent(QDropEvent *event) override;

private:
	void buildMenu();
	void popOut(bool out);
	void setGroup(const QJsonObject &group);
	void setConversations(const QJsonObject &event);
	void showList();
	void select(const QString &conversation);
	void clearMessages();
	void setMessages(const QJsonObject &event);
	void putMessage(const QJsonObject &message);
	void removeMessage(qint64 row);
	MessageWidget *widgetFor(const QJsonObject &message);
	void rebuild();
	void applyTextSize();
	void send();
	void attach();
	/// Ask to send pictures that were pasted or dropped.
	void offer(const Offered &pictures);
	void sendOffered(const Offered &pictures, const QString &conversation);
	/// Bring the chats back from the window of their own.
	void closeSeparate();
	void stickers();
	void addSticker();
	void listMenu(const QPoint &where);
	void cancelAnswer();
	bool looking() const;
	void markRead();
	void notify();
	void newChannel();
	void newPrivateChat();
	void newDirect();
	void settings();
	QJsonObject conversation(const QString &id) const;
	QJsonObject avatarOf(const QString &person) const;
	void command(const char *name, QJsonObject rest = {});

	Controller *m_controller;
	MainWindow *m_window;
	Pictures m_pictures;
	QDockWidget *m_dock      = nullptr;
	QWidget *m_separate      = nullptr;
	QAction *m_separateChats = nullptr;
	QAction *m_newChannel    = nullptr;
	QLabel *m_title;
	QScrollArea *m_scroll;
	QVBoxLayout *m_messages;
	QPushButton *m_older;
	QWidget *m_answering;
	QLabel *m_answeringText;
	Input *m_input;
	QWidget *m_body = nullptr;
	QListWidget *m_list;
	QToolButton *m_emoji;
	QToolButton *m_sticker;
	QToolButton *m_attach;
	QPushButton *m_send;

	QString m_group;
	QString m_me;
	/// Person to name, for the group's members.
	QHash< QString, QString > m_members;
	QJsonArray m_conversations;
	QJsonObject m_settings;
	QJsonArray m_stickers;
	QHash< QString, QJsonObject > m_avatars;
	QString m_current;
	QString m_myAvatar;
	bool m_avatarThisGroup = false;
	/// Whether we have put a picture on the voice server.
	bool m_avatarOnVoice = false;
	qint64 m_replyTo     = 0;
	qint64 m_editing     = 0;
	/// New messages not yet announced.
	QTimer m_announce;
	QList< QJsonObject > m_unannounced;
};

} // namespace Mumopolis

#endif
