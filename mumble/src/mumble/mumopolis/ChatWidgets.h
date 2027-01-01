// MUMOPOLIS: new file. The pieces the chat screen is made of: pictures that
// can move, one message, the box to type in, and the emoji and sticker pickers.
// Everything that came from someone else is shown as plain text (SEC-11).
#ifndef MUMBLE_MUMBLE_MUMOPOLIS_CHATWIDGETS_H_
#define MUMBLE_MUMBLE_MUMOPOLIS_CHATWIDGETS_H_

#include <QtCore/QBuffer>
#include <QtCore/QByteArray>
#include <QtCore/QHash>
#include <QtCore/QJsonObject>
#include <QtCore/QSet>
#include <QtCore/QStringList>
#include <QtGui/QImage>
#include <QtWidgets/QFrame>
#include <QtWidgets/QLabel>
#include <QtWidgets/QPlainTextEdit>

class QHBoxLayout;
class QDropEvent;
class QMimeData;
class QMovie;
class QVBoxLayout;

namespace Mumopolis {

/// The pictures the agent has handed over, asked for as they are needed.
class Pictures : public QObject {
	Q_OBJECT

public:
	using QObject::QObject;

	/// The bytes, or empty after asking for them.
	QByteArray get(const QString &id);
	void store(const QString &id, const QByteArray &data);
	/// The agent says a picture that was missing is here now.
	void ready(const QString &id);
	void clear();

signals:
	void wanted(const QString &id);
	void arrived(const QString &id);

private:
	QHash< QString, QByteArray > m_data;
	QSet< QString > m_asked;
};

/// Whether stickers and GIFs move (CHT-19).
bool animationsOn();
void setAnimationsOn(bool on);

/// A picture or sticker. An animated one starts and stops with a click.
class PictureLabel : public QLabel {
	Q_OBJECT

public:
	/// `picture` is as the agent describes it. `largest` bounds both sides.
	PictureLabel(Pictures *pictures, const QJsonObject &picture, int largest, QWidget *parent = nullptr);

	/// Start or stop, as the setting for all says.
	void refresh();

signals:
	void clicked();

protected:
	void mouseReleaseEvent(QMouseEvent *event) override;

private:
	void load();
	void open();

	Pictures *m_pictures;
	QString m_id;
	bool m_animated;
	int m_largest;
	QByteArray m_data;
	QBuffer m_buffer;
	QMovie *m_movie = nullptr;
};

/// The size of the text in permanent chats, in points; 0 for the system's.
int chatTextSize();
void setChatTextSize(int points);

/// Text with its links made clickable. A link written [title](address) shows
/// both, so that where it goes is seen before it is clicked (CHT-18).
QString richText(const QString &text);
/// Ask, showing the full address, and only then open it.
void openLink(QWidget *parent, const QString &address);

/// One message.
class MessageWidget : public QFrame {
	Q_OBJECT

public:
	MessageWidget(Pictures *pictures, const QJsonObject &message, const QJsonObject &avatar, bool inChannel,
				  QWidget *parent = nullptr);

	const QJsonObject &message() const { return m_message; }
	qint64 row() const;
	/// Messages are ordered by when they were sent, then as they arrived.
	bool before(const QJsonObject &other) const;

signals:
	void replyWanted(const QJsonObject &message);
	void editWanted(const QJsonObject &message);
	void deleteWanted(const QJsonObject &message);
	void reactWanted(qint64 row, const QString &emoji, bool on);

private:
	void menu(const QPoint &where);

	QJsonObject m_message;
};

/// Pictures on the clipboard or being dragged in. Files and the bytes of an
/// animation are kept as they are, so that they still move.
struct Offered {
	QStringList files;
	QByteArray data;
	QImage image;
	/// Only one frame of something that moves was copied.
	bool stillOfAnimation = false;

	bool empty() const { return files.isEmpty() && data.isEmpty() && image.isNull(); }
};

Offered offeredPictures(const QMimeData *source);

/// Take a drag of pictures, always as a copy, so that the file they came from
/// stays where it is. False, and nothing done, for anything else.
bool acceptPictures(QDropEvent *event);

/// Where a message is typed. Enter sends, Shift+Enter starts a new line, Tab
/// finishes an "@name", and a pasted or dropped picture is offered for sending.
class Input : public QPlainTextEdit {
	Q_OBJECT

public:
	explicit Input(QWidget *parent = nullptr);

	void setNames(const QStringList &names) { m_names = names; }

signals:
	void send();
	void escaped();
	void offered(const Mumopolis::Offered &pictures);

protected:
	void keyPressEvent(QKeyEvent *event) override;
	void dragEnterEvent(QDragEnterEvent *event) override;
	void dragMoveEvent(QDragMoveEvent *event) override;
	void dropEvent(QDropEvent *event) override;
	bool canInsertFromMimeData(const QMimeData *source) const override;
	void insertFromMimeData(const QMimeData *source) override;

private:
	bool completeName();

	QStringList m_names;
};

/// The stickers that come with the app, drawn here so that they are our own.
int builtInStickers();
QImage builtInSticker(int number);

/// Show the emoji picker under `anchor`; the chosen one, or empty.
QString pickEmoji(QWidget *anchor);

} // namespace Mumopolis

#endif
