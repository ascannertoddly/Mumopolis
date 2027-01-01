// MUMOPOLIS: new file. Who is on the voice server, as the agent beside it says
// (docs/specs/05-client-and-voice.md, VOI-8 to VOI-11).
#ifndef MUMBLE_MURMUR_MUMOPOLIS_H_
#define MUMBLE_MURMUR_MUMOPOLIS_H_

#include <QtCore/QByteArray>
#include <QtCore/QHash>
#include <QtCore/QString>

/// The group's members, and which member each connection from the agent
/// belongs to. The agent rewrites the file whenever either changes.
class MumopolisRoster {
public:
	struct Member {
		QString name;
		bool admin = false;

		bool operator==(const Member &other) const { return name == other.name && admin == other.admin; }
	};

	/// Empty for an ordinary Mumble server.
	QString path;
	/// Where the voice rooms are written for the agent to pass on (HST-11),
	/// and what was written last.
	QString roomsPath;
	QByteArray rooms;
	/// The group's creator.
	QString owner;
	QHash< QString, Member > members;
	/// The agent's source port for each connection it carries, to the person.
	QHash< quint16, QString > connections;

	bool active() const { return !path.isEmpty(); }
	/// Read the file again. True if the members have changed.
	bool load();

	/// The mark a person's registration carries, and back again.
	static QString markOf(const QString &person);
	static QString personOf(const QString &mark);

private:
	QByteArray m_seen;
};

#endif
