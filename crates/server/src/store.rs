//! People, servers and groups in SQLite. Who is speaking lives only in memory (`lib.rs`).

use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256};
use std::path::Path;
use vozerio_protocol::{
    Access, GroupId, GroupInfo, LookupId, MAX_ENVELOPE_BYTES, MAX_GRANT_BYTES, MAX_GRANTS_PER_MSG,
    MAX_GROUPS_PER_SERVER, MAX_SERVERS_PER_USER, Member, MemberMac, Proof, Refusal, Rekey, ServerColor, ServerId,
    ServerInfo, SpaceId, UserId,
};

const SCHEMA_VERSION: u32 = 1;
const SERVERS_COLUMNS: &str = "
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL,
    owner BLOB NOT NULL REFERENCES users(id),
    color INTEGER NOT NULL DEFAULT 0,
    space BLOB,
    epoch INTEGER NOT NULL DEFAULT 0,
    lookup BLOB UNIQUE,
    envelope BLOB";
/// Name, owner, colour, space, epoch and envelope.
type ServerRow = (String, UserId, u32, Option<SpaceId>, u32, Option<Vec<u8>>);

pub struct Store {
    db: Connection,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        let db = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        Self::init(db)
    }

    #[cfg(test)]
    fn in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(db: Connection) -> Result<Self> {
        // Rebuilding a table with foreign keys on would delete what refers to it.
        db.pragma_update(None, "foreign_keys", false)?;
        let version: u32 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        anyhow::ensure!(version <= SCHEMA_VERSION, "the database is from a newer server");
        if version < SCHEMA_VERSION {
            migrate(&db).context("updating the database")?;
        }
        db.pragma_update(None, "foreign_keys", true)?;
        Ok(Self { db })
    }

    pub fn upsert_user(&self, user: &UserId, name: &str) -> Result<()> {
        self.db.execute(
            "INSERT INTO users (id, name) VALUES (?1, ?2)
             ON CONFLICT(id) DO UPDATE SET name = excluded.name",
            params![user, name],
        )?;
        Ok(())
    }

    pub fn user_exists(&self, user: &UserId) -> Result<bool> {
        Ok(self.db.query_row("SELECT EXISTS (SELECT 1 FROM users WHERE id = ?1)", [user], |r| r.get(0))?)
    }

    pub fn user_count(&self) -> Result<i64> {
        Ok(self.db.query_row("SELECT COUNT(*) FROM users", [], |r| r.get(0))?)
    }

    pub fn server_count(&self) -> Result<i64> {
        Ok(self.db.query_row("SELECT COUNT(*) FROM servers", [], |r| r.get(0))?)
    }

    pub fn create_server(&mut self, owner: &UserId, name: &str, color: ServerColor, key: &Rekey) -> Result<ServerId> {
        self.check_server_limit(owner)?;
        let tx = self.db.transaction()?;
        tx.execute("INSERT INTO servers (name, owner, color) VALUES (?1, ?2, ?3)", params![name, owner, color as u8])?;
        let id = tx.last_insert_rowid();
        set_key(&tx, id, key)?;
        tx.execute("INSERT INTO members (server, user) VALUES (?1, ?2)", params![id, owner])?;
        tx.execute("INSERT INTO groups (server, name) VALUES (?1, 'General')", [id])?;
        tx.commit()?;
        Ok(id)
    }

    pub fn join_server(&self, user: &UserId, lookup: &LookupId) -> Result<ServerId> {
        let id: Option<ServerId> = self
            .db
            .query_row("SELECT id FROM servers WHERE lookup = ?1", [hashed(lookup)], |r| r.get(0))
            .optional()?;
        let Some(id) = id else { return Err(Refusal::InviteNotFound.into()) };
        if !self.is_member(id, user)? {
            self.check_server_limit(user)?;
            self.db.execute("INSERT INTO members (server, user) VALUES (?1, ?2)", params![id, user])?;
        }
        Ok(id)
    }

    /// `false`: the person was not in it, and nothing changed.
    pub fn leave_server(&self, user: &UserId, server: ServerId) -> Result<bool> {
        if self.is_owner(server, user)? {
            return Err(Refusal::OwnerCannotLeave.into());
        }
        Ok(self.db.execute("DELETE FROM members WHERE server = ?1 AND user = ?2", params![server, user])? > 0)
    }

    /// Takes someone out and replaces the key and the code, so what they know stops working.
    pub fn remove_member(&mut self, owner: &UserId, server: ServerId, user: &UserId, key: &Rekey) -> Result<()> {
        self.require_owner(server, owner)?;
        if self.is_owner(server, user)? {
            return Err(Refusal::OwnerCannotBeRemoved.into());
        }
        let tx = self.db.transaction()?;
        if tx.execute("DELETE FROM members WHERE server = ?1 AND user = ?2", params![server, user])? == 0 {
            return Err(Refusal::NotAMember.into());
        }
        set_key(&tx, server, key)?;
        tx.commit()?;
        Ok(())
    }

    pub fn rekey(&mut self, owner: &UserId, server: ServerId, key: &Rekey) -> Result<()> {
        self.require_owner(server, owner)?;
        let tx = self.db.transaction()?;
        set_key(&tx, server, key)?;
        tx.commit()?;
        Ok(())
    }

    /// Kept for the owner to read; only the owner can tell whether it is right.
    pub fn prove(&self, user: &UserId, server: ServerId, epoch: u32, mac: &MemberMac) -> Result<()> {
        if epoch == 0 || epoch > self.epoch(server)? {
            return Err(Refusal::StaleKey.into());
        }
        let changed = self.db.execute(
            "UPDATE members SET proof_epoch = ?3, proof = ?4 WHERE server = ?1 AND user = ?2",
            params![server, user, epoch, mac],
        )?;
        if changed == 0 {
            return Err(Refusal::NotAMember.into());
        }
        Ok(())
    }

    pub fn grant(&mut self, owner: &UserId, server: ServerId, epoch: u32, grants: &[(UserId, Vec<u8>)]) -> Result<()> {
        self.require_owner(server, owner)?;
        if epoch != self.epoch(server)? {
            return Err(Refusal::StaleKey.into());
        }
        if grants.len() > MAX_GRANTS_PER_MSG || grants.iter().any(|(_, g)| g.len() > MAX_GRANT_BYTES) {
            return Err(Refusal::UnexpectedMessage.into());
        }
        let tx = self.db.transaction()?;
        for (user, grant) in grants {
            // Whoever left in the meantime is just skipped.
            tx.execute(
                "UPDATE members SET grant_epoch = ?3, grant_sealed = ?4 WHERE server = ?1 AND user = ?2",
                params![server, user, epoch, grant],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn delete_server(&self, user: &UserId, server: ServerId) -> Result<()> {
        self.require_owner(server, user)?;
        self.db.execute("DELETE FROM servers WHERE id = ?1", [server])?;
        Ok(())
    }

    pub fn create_group(&self, user: &UserId, server: ServerId, name: &str) -> Result<GroupId> {
        self.require_owner(server, user)?;
        let count: i64 =
            self.db.query_row("SELECT COUNT(*) FROM groups WHERE server = ?1", [server], |r| r.get(0))?;
        if count >= MAX_GROUPS_PER_SERVER as i64 {
            return Err(Refusal::GroupLimit.into());
        }
        self.db.execute("INSERT INTO groups (server, name) VALUES (?1, ?2)", params![server, name])?;
        Ok(self.db.last_insert_rowid())
    }

    pub fn delete_group(&self, user: &UserId, group: GroupId) -> Result<ServerId> {
        let Some(server) = self.group_server(group)? else { return Err(Refusal::GroupNotFound.into()) };
        self.require_owner(server, user)?;
        self.db.execute("DELETE FROM groups WHERE id = ?1", [group])?;
        Ok(server)
    }

    /// The group's server, if the person may enter it.
    pub fn group_for_member(&self, user: &UserId, group: GroupId) -> Result<ServerId> {
        match self.group_server(group)? {
            Some(server) if self.is_member(server, user)? => Ok(server),
            _ => Err(Refusal::GroupNotFound.into()),
        }
    }

    pub fn servers_of(&self, user: &UserId) -> Result<Vec<ServerId>> {
        let mut q = self.db.prepare_cached("SELECT server FROM members WHERE user = ?1 ORDER BY server")?;
        Ok(q.query_map([user], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
    }

    pub fn members_of(&self, server: ServerId) -> Result<Vec<UserId>> {
        let mut q = self.db.prepare_cached("SELECT user FROM members WHERE server = ?1")?;
        Ok(q.query_map([server], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
    }

    /// The server's stored data; presence (`online`, `participants`) is filled in by the caller.
    pub fn server_info(&self, server: ServerId, viewer: &UserId) -> Result<ServerInfo> {
        let (name, owner, color, space, epoch, envelope): ServerRow = self.db.query_row(
            "SELECT name, owner, color, space, epoch, envelope FROM servers WHERE id = ?1",
            [server],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
        )?;
        let color = ServerColor::ALL.get(color as usize).copied().unwrap_or_default();
        let grant: Option<Vec<u8>> = self
            .db
            .query_row(
                "SELECT grant_sealed FROM members WHERE server = ?1 AND user = ?2 AND grant_epoch = ?3",
                params![server, viewer, epoch],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        let access = space.zip(envelope).map(|(space, envelope)| Access { space, epoch, envelope, grant });
        let mut q = self.db.prepare_cached("SELECT id, name FROM groups WHERE server = ?1 ORDER BY id")?;
        let groups = q
            .query_map([server], |r| {
                Ok(GroupInfo { id: r.get(0)?, name: r.get(1)?, talking_for: None, participants: Vec::new() })
            })?
            .collect::<rusqlite::Result<_>>()?;
        let mut q = self.db.prepare_cached(
            "SELECT u.id, u.name, m.proof_epoch, m.proof, m.grant_epoch FROM members m JOIN users u ON u.id = m.user
             WHERE m.server = ?1 ORDER BY u.name COLLATE NOCASE, u.id",
        )?;
        let members = q
            .query_map([server], |r| {
                let proof = r.get::<_, Option<u32>>(2)?.zip(r.get(3)?).map(|(epoch, mac)| Proof { epoch, mac });
                Ok(Member { user: r.get(0)?, name: r.get(1)?, online: false, proof, granted: r.get(4)? })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(ServerInfo { id: server, name, color, access, is_owner: owner == *viewer, groups, members })
    }

    /// 0: the server has no key yet.
    fn epoch(&self, server: ServerId) -> Result<u32> {
        let epoch = self.db.query_row("SELECT epoch FROM servers WHERE id = ?1", [server], |r| r.get(0)).optional()?;
        epoch.ok_or_else(|| Refusal::NotAMember.into())
    }

    pub fn group_server(&self, group: GroupId) -> Result<Option<ServerId>> {
        Ok(self
            .db
            .query_row("SELECT server FROM groups WHERE id = ?1", [group], |r| r.get(0))
            .optional()?)
    }

    fn is_member(&self, server: ServerId, user: &UserId) -> Result<bool> {
        Ok(self.db.query_row(
            "SELECT EXISTS (SELECT 1 FROM members WHERE server = ?1 AND user = ?2)",
            params![server, user],
            |r| r.get(0),
        )?)
    }

    fn is_owner(&self, server: ServerId, user: &UserId) -> Result<bool> {
        Ok(self.db.query_row(
            "SELECT EXISTS (SELECT 1 FROM servers WHERE id = ?1 AND owner = ?2)",
            params![server, user],
            |r| r.get(0),
        )?)
    }

    fn require_owner(&self, server: ServerId, user: &UserId) -> Result<()> {
        if !self.is_owner(server, user)? {
            return Err(Refusal::OwnerOnly.into());
        }
        Ok(())
    }

    fn check_server_limit(&self, user: &UserId) -> Result<()> {
        let count: i64 =
            self.db.query_row("SELECT COUNT(*) FROM members WHERE user = ?1", [user], |r| r.get(0))?;
        if count >= MAX_SERVERS_PER_USER as i64 {
            return Err(Refusal::ServerLimit.into());
        }
        Ok(())
    }
}

/// The server keeps the hash, so that a copy of the database does not let anyone in.
fn hashed(lookup: &LookupId) -> [u8; 32] {
    Sha256::digest(lookup).into()
}

/// The new epoch has to be the next one: two changes made at once must not overwrite each other.
fn set_key(db: &Connection, server: ServerId, key: &Rekey) -> Result<()> {
    if key.invitation.envelope.len() > MAX_ENVELOPE_BYTES {
        return Err(Refusal::UnexpectedMessage.into());
    }
    let changed = db.execute(
        "UPDATE servers SET space = ?2, epoch = ?3, lookup = ?4, envelope = ?5 WHERE id = ?1 AND epoch = ?3 - 1",
        params![server, key.space, key.epoch, hashed(&key.invitation.lookup), key.invitation.envelope],
    )?;
    if changed == 0 {
        return Err(Refusal::StaleKey.into());
    }
    Ok(())
}

/// Takes a database at any earlier version to the current one, in one transaction.
fn migrate(db: &Connection) -> Result<()> {
    let has = |table: &str, column: &str| -> Result<bool> {
        Ok(db.query_row(
            "SELECT EXISTS (SELECT 1 FROM pragma_table_info(?1) WHERE name = ?2)",
            [table, column],
            |r| r.get(0),
        )?)
    };
    let tx = db.unchecked_transaction()?;
    // Version 1: the server no longer knows the invite code (servers before it lose theirs, and the
    // owner's app makes a new one).
    if has("servers", "invite")? {
        let color = if has("servers", "color")? { "color" } else { "(id - 1) % 5" };
        tx.execute_batch(&format!(
            "CREATE TABLE servers_new ({SERVERS_COLUMNS});
             INSERT INTO servers_new (id, name, owner, color) SELECT id, name, owner, {color} FROM servers;
             -- The new table carries on the numbering, so an id that was deleted is not used again.
             DELETE FROM sqlite_sequence WHERE name = 'servers_new';
             UPDATE sqlite_sequence SET name = 'servers_new' WHERE name = 'servers';
             DROP TABLE servers;
             ALTER TABLE servers_new RENAME TO servers;
             ALTER TABLE members ADD COLUMN proof_epoch INTEGER;
             ALTER TABLE members ADD COLUMN proof BLOB;
             ALTER TABLE members ADD COLUMN grant_epoch INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE members ADD COLUMN grant_sealed BLOB;"
        ))?;
    }
    tx.execute_batch(&format!(
        "CREATE TABLE IF NOT EXISTS users (
             id BLOB PRIMARY KEY,
             name TEXT NOT NULL
         );
         CREATE TABLE IF NOT EXISTS servers ({SERVERS_COLUMNS});
         CREATE TABLE IF NOT EXISTS members (
             server INTEGER NOT NULL REFERENCES servers(id) ON DELETE CASCADE,
             user BLOB NOT NULL REFERENCES users(id) ON DELETE CASCADE,
             proof_epoch INTEGER,
             proof BLOB,
             grant_epoch INTEGER NOT NULL DEFAULT 0,
             grant_sealed BLOB,
             PRIMARY KEY (server, user)
         );
         CREATE INDEX IF NOT EXISTS members_user ON members(user);
         CREATE TABLE IF NOT EXISTS groups (
             id INTEGER PRIMARY KEY AUTOINCREMENT,
             server INTEGER NOT NULL REFERENCES servers(id) ON DELETE CASCADE,
             name TEXT NOT NULL
         );
         CREATE INDEX IF NOT EXISTS groups_server ON groups(server);
         PRAGMA user_version = {SCHEMA_VERSION};"
    ))?;
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use vozerio_protocol::Invitation;

    const ANA: UserId = [1; 32];
    const BIA: UserId = [2; 32];

    fn store() -> Store {
        let s = Store::in_memory().unwrap();
        s.upsert_user(&ANA, "Ana").unwrap();
        s.upsert_user(&BIA, "Bia").unwrap();
        s
    }

    fn key(epoch: u32, code: u8) -> Rekey {
        let invitation = Invitation { lookup: [code; 16], envelope: vec![code; 90] };
        Rekey { space: [7; 16], epoch, invitation }
    }

    fn create(s: &mut Store) -> ServerId {
        s.create_server(&ANA, "Home", ServerColor::Sky, &key(1, 1)).unwrap()
    }

    fn refusal(r: Result<()>) -> Refusal {
        r.unwrap_err().downcast::<Refusal>().unwrap()
    }

    #[test]
    fn create_and_join_by_invite() {
        let mut s = store();
        let id = create(&mut s);
        let info = s.server_info(id, &ANA).unwrap();
        assert!(info.is_owner);
        assert_eq!(info.color, ServerColor::Sky);
        assert_eq!(info.groups[0].name, "General");
        let access = info.access.unwrap();
        assert_eq!((access.epoch, access.space, access.envelope), (1, [7; 16], vec![1; 90]));
        assert_eq!(s.join_server(&BIA, &[1; 16]).unwrap(), id);
        s.join_server(&BIA, &[1; 16]).unwrap();
        assert_eq!(s.members_of(id).unwrap().len(), 2);
        assert!(!s.server_info(id, &BIA).unwrap().is_owner);
        assert!(s.join_server(&BIA, &[2; 16]).is_err());
        let stored: Vec<u8> = s.db.query_row("SELECT lookup FROM servers", [], |r| r.get(0)).unwrap();
        assert!(!stored.windows(16).any(|w| w == [1; 16]), "only the hash is kept");
    }

    #[test]
    fn an_old_database_keeps_everything_but_the_codes() {
        let db = Connection::open_in_memory().unwrap();
        db.pragma_update(None, "foreign_keys", true).unwrap();
        // The first version had no colours.
        db.execute_batch(
            "CREATE TABLE users (id BLOB PRIMARY KEY, name TEXT NOT NULL);
             CREATE TABLE servers (id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL,
                 invite TEXT NOT NULL UNIQUE, owner BLOB NOT NULL REFERENCES users(id));
             CREATE TABLE members (server INTEGER NOT NULL REFERENCES servers(id) ON DELETE CASCADE,
                 user BLOB NOT NULL REFERENCES users(id) ON DELETE CASCADE, PRIMARY KEY (server, user));
             CREATE TABLE groups (id INTEGER PRIMARY KEY AUTOINCREMENT,
                 server INTEGER NOT NULL REFERENCES servers(id) ON DELETE CASCADE, name TEXT NOT NULL);
             INSERT INTO users VALUES (zeroblob(32), 'Ana');
             INSERT INTO servers (name, invite, owner) VALUES ('Home', 'A', zeroblob(32)), ('Street', 'B', zeroblob(32));
             INSERT INTO members VALUES (1, zeroblob(32)), (2, zeroblob(32));
             INSERT INTO groups (server, name) VALUES (1, 'General'), (2, 'Games');
             INSERT INTO servers (name, invite, owner) VALUES ('Gone', 'C', zeroblob(32));
             DELETE FROM servers WHERE id = 3;",
        )
        .unwrap();
        let mut s = Store::init(db).unwrap();
        let info = |s: &Store, id| s.server_info(id, &[0; 32]).unwrap();
        let (home, street) = (info(&s, 1), info(&s, 2));
        assert_eq!((home.name.as_str(), home.color, &home.access), ("Home", ServerColor::Guava, &None));
        assert_eq!((street.name.as_str(), street.color), ("Street", ServerColor::PassionFruit));
        assert_eq!((home.members.len(), home.groups.len(), street.groups[0].name.as_str()), (1, 1, "Games"));
        // The owner's app then creates the key.
        s.rekey(&[0; 32], 1, &key(1, 1)).unwrap();
        assert_eq!(info(&s, 1).access.unwrap().epoch, 1);
        assert_eq!(s.create_server(&[0; 32], "New", ServerColor::Ipe, &key(1, 2)).unwrap(), 4);
    }

    #[test]
    fn only_the_owner_manages() {
        let mut s = store();
        let id = create(&mut s);
        s.join_server(&BIA, &[1; 16]).unwrap();
        assert!(s.create_group(&BIA, id, "X").is_err());
        assert!(s.delete_server(&BIA, id).is_err());
        assert!(s.leave_server(&ANA, id).is_err());
        assert_eq!(refusal(s.rekey(&BIA, id, &key(2, 2))), Refusal::OwnerOnly);
        assert_eq!(refusal(s.grant(&BIA, id, 1, &[])), Refusal::OwnerOnly);
        let g = s.create_group(&ANA, id, "Games").unwrap();
        assert!(s.delete_group(&BIA, g).is_err());
        s.delete_group(&ANA, g).unwrap();
        s.delete_server(&ANA, id).unwrap();
        assert!(s.servers_of(&BIA).unwrap().is_empty());
    }

    #[test]
    fn groups_are_for_members_only() {
        let mut s = store();
        let id = create(&mut s);
        let g = s.server_info(id, &ANA).unwrap().groups[0].id;
        assert_eq!(s.group_for_member(&ANA, g).unwrap(), id);
        assert!(s.group_for_member(&BIA, g).is_err());
    }

    #[test]
    fn removing_a_member_replaces_the_invite() {
        let mut s = store();
        let id = create(&mut s);
        s.join_server(&BIA, &[1; 16]).unwrap();
        assert_eq!(refusal(s.remove_member(&BIA, id, &ANA, &key(2, 2))), Refusal::OwnerOnly);
        assert_eq!(refusal(s.remove_member(&ANA, id, &ANA, &key(2, 2))), Refusal::OwnerCannotBeRemoved);
        assert_eq!(refusal(s.remove_member(&ANA, id, &[9; 32], &key(2, 2))), Refusal::NotAMember);
        // Not the next epoch: nothing changes, not even the membership.
        assert_eq!(refusal(s.remove_member(&ANA, id, &BIA, &key(3, 2))), Refusal::StaleKey);
        assert_eq!(s.members_of(id).unwrap().len(), 2);

        s.remove_member(&ANA, id, &BIA, &key(2, 2)).unwrap();
        assert_eq!(s.members_of(id).unwrap(), vec![ANA]);
        assert!(s.join_server(&BIA, &[1; 16]).is_err());
        s.join_server(&BIA, &[2; 16]).unwrap();
    }

    #[test]
    fn proofs_and_grants_follow_the_member() {
        let mut s = store();
        let id = create(&mut s);
        s.join_server(&BIA, &[1; 16]).unwrap();
        let bia = |s: &Store| {
            let info = s.server_info(id, &BIA).unwrap();
            let me = info.members.into_iter().find(|m| m.user == BIA).unwrap();
            (me.proof, me.granted, info.access.unwrap().grant)
        };
        assert_eq!(bia(&s), (None, 0, None));
        assert_eq!(refusal(s.prove(&BIA, id, 2, &[3; 32])), Refusal::StaleKey);
        s.prove(&BIA, id, 1, &[3; 32]).unwrap();
        s.rekey(&ANA, id, &key(2, 2)).unwrap();
        assert_eq!(refusal(s.grant(&ANA, id, 1, &[(BIA, vec![4])])), Refusal::StaleKey);
        assert!(s.grant(&ANA, id, 2, &[(BIA, vec![4; MAX_GRANT_BYTES + 1])]).is_err());
        s.grant(&ANA, id, 2, &[(BIA, vec![4]), ([9; 32], vec![5])]).unwrap();
        assert_eq!(bia(&s), (Some(Proof { epoch: 1, mac: [3; 32] }), 2, Some(vec![4])));
        // A grant of an older epoch is not handed out.
        s.rekey(&ANA, id, &key(3, 3)).unwrap();
        assert_eq!(bia(&s).2, None);
        s.leave_server(&BIA, id).unwrap();
        s.join_server(&BIA, &[3; 16]).unwrap();
        assert_eq!(bia(&s), (None, 0, None), "coming back starts over");
    }
}
