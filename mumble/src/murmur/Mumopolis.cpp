// MUMOPOLIS: new file. A private group's voice server knows its members from
// the agent, which has already checked their device keys. Each is registered,
// and the group's admins are the server's admins (VOI-8 to VOI-11).

#include "Mumopolis.h"

#include "ACL.h"
#include "Ban.h"
#include "Channel.h"
#include "Group.h"
#include "Meta.h"
#include "MumbleConstants.h"
#include "Server.h"
#include "ServerUser.h"
#include "database/UserProperty.h"

#include <QtCore/QFile>
#include <QtCore/QJsonArray>
#include <QtCore/QJsonDocument>
#include <QtCore/QJsonObject>
#include <QtCore/QRegularExpression>
#include <QtCore/QSaveFile>
#include <QtCore/QSettings>
#include <QtCore/QTimeZone>
#include <QtCore/QTimer>

using ::mumble::server::db::UserProperty;

namespace {
const char *const MARK = "@person.mumopolis.invalid";
/// Far more than 25 members and their connections need.
constexpr qint64 MAX_ROSTER = 256 * 1024;
/// The largest copy of the voice rooms the agent passes on.
constexpr qint64 MAX_ROOMS = 1024 * 1024;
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
	m_mumopolis.roomsPath = Meta::mp->qsSettings->value(QLatin1String("mumopolisRooms")).toString();
	mumopolisRefresh();
	mumopolisImportRooms();
	mumopolisExportRooms();
	// So that a new admin, or someone removed, need not reconnect.
	auto *timer = new QTimer(this);
	connect(timer, &QTimer::timeout, this, [this]() {
		mumopolisRefresh();
		mumopolisExportRooms();
	});
	timer->start(1000);
}

// HST-11: the rooms, their permissions and the bans go with the group, so that
// the next PC to host has them. People are named as the group knows them,
// because each server numbers them its own way.
void Server::mumopolisExportRooms() {
	if (m_mumopolis.roomsPath.isEmpty()) {
		return;
	}

	QHash< int, QString > people;
	for (unsigned int id : m_dbWrapper.getRegisteredUserIDs(iServerNum)) {
		const QString person = MumopolisRoster::personOf(
			m_dbWrapper.getRegisteredUserDetails(iServerNum, id).value(static_cast< int >(UserProperty::Email)));
		if (!person.isEmpty()) {
			people.insert(static_cast< int >(id), person);
		}
	}
	const auto named = [&people](const QSet< int > &ids) {
		QStringList list;
		for (int id : ids) {
			if (people.contains(id)) {
				list << people.value(id);
			}
		}
		list.sort();
		return QJsonArray::fromStringList(list);
	};

	QJsonArray channels;
	// Parents come before their rooms.
	QList< Channel * > waiting{ qhChannels.value(0) };
	while (!waiting.isEmpty()) {
		Channel *c = waiting.takeFirst();
		if (!c || c->bTemporary) {
			continue;
		}
		QList< Channel * > children = c->qlChannels;
		std::sort(children.begin(), children.end(), [](const Channel *a, const Channel *b) { return a->iId < b->iId; });
		waiting << children;

		QJsonArray acls;
		for (const ChanACL *a : c->qlACL) {
			QJsonObject acl{ { QLatin1String("here"), a->bApplyHere },
							 { QLatin1String("subs"), a->bApplySubs },
							 { QLatin1String("allow"), static_cast< int >(a->pAllow) },
							 { QLatin1String("deny"), static_cast< int >(a->pDeny) } };
			if (a->iUserId >= 0) {
				if (!people.contains(a->iUserId)) {
					continue;
				}
				acl.insert(QLatin1String("person"), people.value(a->iUserId));
			} else {
				acl.insert(QLatin1String("group"), a->qsGroup);
			}
			acls.append(acl);
		}

		QJsonArray groups;
		QStringList names = c->qhGroups.keys();
		names.sort();
		for (const QString &name : names) {
			const Group *g = c->qhGroups.value(name);
			groups.append(QJsonObject{ { QLatin1String("name"), name },
									   { QLatin1String("inherit"), g->bInherit },
									   { QLatin1String("inheritable"), g->bInheritable },
									   { QLatin1String("add"), named(g->qsAdd) },
									   { QLatin1String("remove"), named(g->qsRemove) } });
		}

		QList< int > linked;
		for (const Channel *other : c->qsPermLinks) {
			linked << static_cast< int >(other->iId);
		}
		std::sort(linked.begin(), linked.end());
		QJsonArray links;
		for (int id : linked) {
			links.append(id);
		}

		channels.append(QJsonObject{ { QLatin1String("id"), static_cast< int >(c->iId) },
									 { QLatin1String("parent"), c->cParent ? static_cast< int >(c->cParent->iId) : -1 },
									 { QLatin1String("name"), c->qsName },
									 { QLatin1String("description"), c->qsDesc },
									 { QLatin1String("position"), c->iPosition },
									 { QLatin1String("maxUsers"), static_cast< int >(c->uiMaxUsers) },
									 { QLatin1String("inheritACL"), c->bInheritACL },
									 { QLatin1String("links"), links },
									 { QLatin1String("groups"), groups },
									 { QLatin1String("acls"), acls } });
	}

	QJsonArray bans;
	for (const Ban &ban : m_bans) {
		bans.append(
			QJsonObject{ { QLatin1String("address"),
						   QString::fromLatin1(QByteArray::fromStdString(ban.haAddress.toStdString()).toBase64()) },
						 { QLatin1String("mask"), ban.iMask },
						 { QLatin1String("username"), ban.qsUsername },
						 { QLatin1String("hash"), ban.qsHash },
						 { QLatin1String("reason"), ban.qsReason },
						 { QLatin1String("start"), ban.qdtStart.toString(Qt::ISODate) },
						 { QLatin1String("duration"), static_cast< qint64 >(ban.iDuration) } });
	}

	const QByteArray text =
		QJsonDocument(QJsonObject{ { QLatin1String("channels"), channels }, { QLatin1String("bans"), bans } })
			.toJson(QJsonDocument::Compact);
	if (text == m_mumopolis.rooms) {
		return;
	}
	QSaveFile file(m_mumopolis.roomsPath);
	if (file.open(QIODevice::WriteOnly) && file.write(text) == text.size() && file.commit()) {
		m_mumopolis.rooms = text;
	}
}

// The agent puts the last host's copy beside a new, empty database.
void Server::mumopolisImportRooms() {
	if (m_mumopolis.roomsPath.isEmpty()) {
		return;
	}
	QFile file(m_mumopolis.roomsPath + QLatin1String(".import"));
	if (!file.open(QIODevice::ReadOnly)) {
		return;
	}
	const QJsonObject root = QJsonDocument::fromJson(file.read(MAX_ROOMS)).object();
	file.close();
	file.remove();

	QHash< QString, int > ids;
	for (auto it = m_mumopolis.members.constBegin(); it != m_mumopolis.members.constEnd(); ++it) {
		const QString mark = MumopolisRoster::markOf(it.key());
		const std::optional< unsigned int > known =
			m_dbWrapper.findRegisteredUserByEmail(iServerNum, mark.toStdString());
		if (known) {
			ids.insert(it.key(), static_cast< int >(*known));
			continue;
		}
		const QString name = mumopolisName(it->name, -1);
		if (name.isEmpty()) {
			continue;
		}
		ServerUserInfo info;
		info.iId       = -1;
		info.cChannel  = nullptr;
		info.bVerified = false;
		info.qsName    = name;
		info.qslEmail  = QStringList{ mark };
		ids.insert(it.key(), static_cast< int >(m_dbWrapper.registerUser(iServerNum, info)));
	}
	const auto numbered = [&ids](const QJsonValue &list) {
		QSet< int > set;
		for (const QJsonValue &person : list.toArray()) {
			if (ids.contains(person.toString())) {
				set << ids.value(person.toString());
			}
		}
		return set;
	};

	QHash< int, Channel * > made;
	QList< QPair< Channel *, QJsonArray > > links;
	for (const QJsonValue &value : root.value(QLatin1String("channels")).toArray()) {
		const QJsonObject room = value.toObject();
		const int id           = room.value(QLatin1String("id")).toInt(-1);
		const QString name     = room.value(QLatin1String("name")).toString();
		const int position     = room.value(QLatin1String("position")).toInt();
		const auto maxUsers = static_cast< unsigned int >(std::max(0, room.value(QLatin1String("maxUsers")).toInt()));
		Channel *c          = nullptr;
		if (id == 0) {
			c             = qhChannels.value(0);
			c->iPosition  = position;
			c->uiMaxUsers = maxUsers;
		} else {
			Channel *parent = made.value(room.value(QLatin1String("parent")).toInt(-1));
			if (!parent || !validateChannelName(name)) {
				continue;
			}
			c = createNewChannel(parent, name, false, position, maxUsers);
		}
		made.insert(id, c);
		links.append({ c, room.value(QLatin1String("links")).toArray() });

		const QString description = room.value(QLatin1String("description")).toString();
		if (!description.isEmpty()) {
			hashAssign(c->qsDesc, c->qbaDescHash, description);
		}
		c->bInheritACL = room.value(QLatin1String("inheritACL")).toBool(true);

		// The copy replaces what a new server starts with.
		qDeleteAll(c->qhGroups);
		c->qhGroups.clear();
		qDeleteAll(c->qlACL);
		c->qlACL.clear();
		for (const QJsonValue &entry : room.value(QLatin1String("groups")).toArray()) {
			const QJsonObject group = entry.toObject();
			Group *g                = new Group(c, group.value(QLatin1String("name")).toString());
			g->bInherit             = group.value(QLatin1String("inherit")).toBool(true);
			g->bInheritable         = group.value(QLatin1String("inheritable")).toBool(true);
			g->qsAdd                = numbered(group.value(QLatin1String("add")));
			g->qsRemove             = numbered(group.value(QLatin1String("remove")));
		}
		for (const QJsonValue &entry : room.value(QLatin1String("acls")).toArray()) {
			const QJsonObject acl = entry.toObject();
			const QString person  = acl.value(QLatin1String("person")).toString();
			if (!person.isEmpty() && !ids.contains(person)) {
				continue;
			}
			ChanACL *a    = new ChanACL(c);
			a->bApplyHere = acl.value(QLatin1String("here")).toBool();
			a->bApplySubs = acl.value(QLatin1String("subs")).toBool();
			if (person.isEmpty()) {
				a->qsGroup = acl.value(QLatin1String("group")).toString();
			} else {
				a->iUserId = ids.value(person);
			}
			a->pAllow = static_cast< ChanACL::Permissions >(acl.value(QLatin1String("allow")).toInt()) & ChanACL::All;
			a->pDeny  = static_cast< ChanACL::Permissions >(acl.value(QLatin1String("deny")).toInt()) & ChanACL::All;
		}
		m_dbWrapper.updateChannelData(iServerNum, *c);
	}
	for (const auto &link : links) {
		for (const QJsonValue &other : link.second) {
			Channel *to = made.value(other.toInt(-1));
			if (to && !link.first->qsPermLinks.contains(to)) {
				linkChannels(*link.first, *to);
			}
		}
	}

	m_bans.clear();
	for (const QJsonValue &value : root.value(QLatin1String("bans")).toArray()) {
		const QJsonObject from = value.toObject();
		Ban ban;
		ban.haAddress =
			QByteArray::fromBase64(from.value(QLatin1String("address")).toString().toLatin1()).toStdString();
		ban.iMask      = from.value(QLatin1String("mask")).toInt();
		ban.qsUsername = from.value(QLatin1String("username")).toString();
		ban.qsHash     = from.value(QLatin1String("hash")).toString();
		ban.qsReason   = from.value(QLatin1String("reason")).toString();
		ban.qdtStart   = QDateTime::fromString(from.value(QLatin1String("start")).toString(), Qt::ISODate);
#if QT_VERSION >= QT_VERSION_CHECK(6, 5, 0)
		ban.qdtStart.setTimeZone(QTimeZone::UTC);
#else
		ban.qdtStart.setTimeSpec(Qt::UTC);
#endif
		ban.iDuration = static_cast< unsigned int >(from.value(QLatin1String("duration")).toVariant().toLongLong());
		if (ban.isValid()) {
			m_bans.push_back(ban);
		}
	}
	m_dbWrapper.saveBans(iServerNum, m_bans);
	clearACLCache();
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
