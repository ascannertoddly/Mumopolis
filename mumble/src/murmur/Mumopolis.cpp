// MUMOPOLIS: new file. A private group's voice server knows its members from
// the agent, which has already checked their device keys. Each is registered,
// and the group's admins are the server's admins (VOI-8 to VOI-11).

#include "Mumopolis.h"

#include "Meta.h"
#include "MumbleConstants.h"
#include "Server.h"
#include "ServerUser.h"
#include "database/UserProperty.h"

#include <QtCore/QFile>
#include <QtCore/QJsonDocument>
#include <QtCore/QJsonObject>
#include <QtCore/QRegularExpression>
#include <QtCore/QSettings>
#include <QtCore/QTimer>

using ::mumble::server::db::UserProperty;

namespace {
const char *const MARK = "@person.mumopolis.invalid";
/// Far more than 25 members and their connections need.
constexpr qint64 MAX_ROSTER = 256 * 1024;
} // namespace

QString MumopolisRoster::markOf(const QString &person) {
	return person + QLatin1String(MARK);
}

QString MumopolisRoster::personOf(const QString &mark) {
	const QString suffix = QLatin1String(MARK);
	return mark.endsWith(suffix) ? mark.chopped(suffix.size()) : QString();
}

bool MumopolisRoster::load() {
	QFile file(path);
	if (!file.open(QIODevice::ReadOnly)) {
		return false;
	}
	const QByteArray text = file.read(MAX_ROSTER);
	if (text == m_seen) {
		return false;
	}
	const QJsonObject root = QJsonDocument::fromJson(text).object();
	const QString creator  = root.value(QLatin1String("owner")).toString();
	if (creator.isEmpty()) {
		// Not a whole roster: keep what we had.
		return false;
	}
	m_seen = text;

	QHash< QString, Member > listed;
	const QJsonObject people = root.value(QLatin1String("members")).toObject();
	for (auto it = people.begin(); it != people.end(); ++it) {
		const QJsonObject member = it.value().toObject();
		listed.insert(it.key(), { member.value(QLatin1String("name")).toString(),
								  member.value(QLatin1String("admin")).toBool() });
	}

	connections.clear();
	const QJsonObject carried = root.value(QLatin1String("connections")).toObject();
	for (auto it = carried.begin(); it != carried.end(); ++it) {
		connections.insert(it.key().toUShort(), it.value().toString());
	}

	const bool changed = creator != owner || listed != members;
	owner              = creator;
	members            = listed;
	return changed;
}

void Server::mumopolisStart() {
	m_mumopolis.path = Meta::mp->qsSettings->value(QLatin1String("mumopolisMembers")).toString();
	if (!m_mumopolis.active()) {
		return;
	}
	mumopolisRefresh();
	// So that a new admin, or someone removed, need not reconnect.
	auto *timer = new QTimer(this);
	connect(timer, &QTimer::timeout, this, [this]() { mumopolisRefresh(); });
	timer->start(1000);
}

void Server::mumopolisRefresh() {
	if (!m_mumopolis.active() || !m_mumopolis.load()) {
		return;
	}

	// Registrations of people who are no longer members.
	for (unsigned int id : m_dbWrapper.getRegisteredUserIDs(iServerNum)) {
		if (id == Mumble::SUPERUSER_ID) {
			continue;
		}
		const QMap< int, QString > details = m_dbWrapper.getRegisteredUserDetails(iServerNum, id);
		const QString person = MumopolisRoster::personOf(details.value(static_cast< int >(UserProperty::Email)));
		if (!m_mumopolis.members.contains(person)) {
			unregisterUser(static_cast< int >(id));
		}
	}

	for (ServerUser *user : qhUsers.values()) {
		const auto member = m_mumopolis.members.constFind(user->qsMumopolisPerson);
		if (member == m_mumopolis.members.constEnd()) {
			user->disconnectSocket();
			continue;
		}
		{
			QWriteLocker lock(&qrwlVoiceThread);
			user->bMumopolisAdmin = member->admin;
			user->bMumopolisOwner = user->qsMumopolisPerson == m_mumopolis.owner;
		}
		clearACLCache(user);
	}
}

bool Server::mumopolisIsOwner(const ServerUser &user) {
	mumopolisRefresh();
	return m_mumopolis.active() && user.peerAddress().isLoopback()
		   && m_mumopolis.connections.value(user.peerPort()) == m_mumopolis.owner;
}

QString Server::mumopolisName(const QString &wanted, int ownID) {
	static const QRegularExpression refused(QLatin1String("[^ \\-=\\w\\[\\]\\{\\}\\(\\)\\@\\|\\.]"),
											QRegularExpression::UseUnicodePropertiesOption);
	QString base = wanted;
	base         = base.replace(refused, QLatin1String("_")).left(128).trimmed();

	QString name = base;
	for (int number = 2; !base.isEmpty() && number < 100; ++number) {
		const int holder = m_dbWrapper.registeredUserNameToID(iServerNum, name.toStdString());
		if ((holder < 0 || holder == ownID) && name.compare(QLatin1String("SuperUser"), Qt::CaseInsensitive) != 0
			&& validateUserName(name)) {
			return name;
		}
		name = QString::fromLatin1("%1 (%2)").arg(base).arg(number);
	}
	return QString();
}

int Server::mumopolisAuthenticate(ServerUser &user, const QString &password) {
	constexpr int REFUSED = -1;

	mumopolisRefresh();
	if ((!qsPassword.isEmpty() && password != qsPassword) || !user.peerAddress().isLoopback()
		|| user.qsHash.isEmpty()) {
		return REFUSED;
	}
	// Who the agent says this connection is. A name or certificate the client
	// shows proves nothing here, so SuperUser cannot log in either.
	const QString person = m_mumopolis.connections.value(user.peerPort());
	const auto member    = m_mumopolis.members.constFind(person);
	if (member == m_mumopolis.members.constEnd()) {
		return REFUSED;
	}

	const QString mark                        = MumopolisRoster::markOf(person);
	const std::optional< unsigned int > known = m_dbWrapper.findRegisteredUserByEmail(iServerNum, mark.toStdString());
	const QString name                        = mumopolisName(member->name, known ? static_cast< int >(*known) : -1);
	if (name.isEmpty()) {
		return REFUSED;
	}

	int id = -1;
	if (known) {
		id = static_cast< int >(*known);
		QMap< int, QString > properties;
		properties.insert(static_cast< int >(UserProperty::Name), name);
		properties.insert(static_cast< int >(UserProperty::CertificateHash), user.qsHash);
		if (!setUserProperties(id, properties)) {
			return REFUSED;
		}
	} else {
		ServerUserInfo info;
		info.iId       = -1;
		info.cChannel  = nullptr;
		info.bVerified = false;
		info.qsName    = name;
		info.qsHash    = user.qsHash;
		info.qslEmail  = QStringList{ mark };
		id             = static_cast< int >(m_dbWrapper.registerUser(iServerNum, info));
	}
	qhUserNameCache.remove(id);
	qhUserIDCache.remove(name);

	user.qsName = name;
	QWriteLocker lock(&qrwlVoiceThread);
	user.qsMumopolisPerson = person;
	user.bMumopolisAdmin   = member->admin;
	user.bMumopolisOwner   = person == m_mumopolis.owner;
	return id;
}
