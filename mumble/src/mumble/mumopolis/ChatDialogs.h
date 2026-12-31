// MUMOPOLIS: new file. The windows that ask about chat things, so that the
// chat itself stays clear (UI-3).
#ifndef MUMBLE_MUMBLE_MUMOPOLIS_CHATDIALOGS_H_
#define MUMBLE_MUMBLE_MUMOPOLIS_CHATDIALOGS_H_

#include <QtCore/QByteArray>
#include <QtCore/QHash>
#include <QtCore/QJsonArray>
#include <QtCore/QJsonObject>
#include <QtCore/QList>
#include <QtCore/QStringList>

class QWidget;

namespace Mumopolis {

class Pictures;

struct StickerChoice {
	int builtIn = -1;
	QString custom;
	QString remove;
	bool add = false;
};

StickerChoice pickSticker(QWidget *anchor, Pictures *pictures, const QJsonArray &group, bool customAllowed);

/// Choose members. With `name`, a chat's name is asked for and several may be
/// chosen; without, one person.
QStringList pickPeople(QWidget *parent, const QString &title, const QHash< QString, QString > &people, QString *name);

struct AvatarChoice {
	bool changed = false;
	/// Empty to remove the picture.
	QString path;
	bool thisGroup = false;
};

AvatarChoice pickAvatar(QWidget *parent, const QByteArray &current, bool thisGroup);

/// The settings window. Returns the commands for what was changed.
QList< QJsonObject > chatSettings(QWidget *parent, const QJsonObject &settings,
								  const QHash< QString, QString > &members, const QString &me);

} // namespace Mumopolis

#endif
