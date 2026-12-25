//! People, servers and groups in SQLite. Who is speaking lives only in memory (`lib.rs`).

use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, params};
use std::path::Path;
use vozerio_protocol::{
    GroupId, GroupInfo, MAX_GROUPS_PER_SERVER, MAX_SERVERS_PER_USER, Member, Refusal, ServerColor, ServerId,
    ServerInfo, UserId,
};

/// Without characters that look alike (0/O, 1/I/L).
const INVITE_ALPHABET: &[u8; 31] = b"ABCDEFGHJKMNPQRSTUVWXYZ23456789";
const INVITE_LEN: usize = 10;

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
        db.pragma_update(None, "foreign_keys", true)?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS users (
                 id BLOB PRIMARY KEY,
                 name TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS servers (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 name TEXT NOT NULL,
                 invite TEXT NOT NULL UNIQUE,
                 owner BLOB NOT NULL REFERENCES users(id)
             );
             CREATE TABLE IF NOT EXISTS members (
                 server INTEGER NOT NULL REFERENCES servers(id) ON DELETE CASCADE,
                 user BLOB NOT NULL REFERENCES users(id) ON DELETE CASCADE,
                 PRIMARY KEY (server, user)
             );
             CREATE INDEX IF NOT EXISTS members_user ON members(user);
             CREATE TABLE IF NOT EXISTS groups (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 server INTEGER NOT NULL REFERENCES servers(id) ON DELETE CASCADE,
                 name TEXT NOT NULL
             );
             CREATE INDEX IF NOT EXISTS groups_server ON groups(server);",
        )?;
        // Databases created before servers had a colour.
        let has_color: bool = db.query_row(
            "SELECT EXISTS (SELECT 1 FROM pragma_table_info('servers') WHERE name = 'color')",
            [],
            |r| r.get(0),
        )?;
        if !has_color {
            db.execute_batch(
                "BEGIN;
                 ALTER TABLE servers ADD COLUMN color INTEGER NOT NULL DEFAULT 0;
                 UPDATE servers SET color = (id - 1) % 5;
                 COMMIT;",
            )?;
        }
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

    pub fn create_server(&mut self, owner: &UserId, name: &str, color: ServerColor) -> Result<ServerId> {
        self.check_server_limit(owner)?;
        let invite = new_invite()?;
        let tx = self.db.transaction()?;
        tx.execute(
            "INSERT INTO servers (name, invite, owner, color) VALUES (?1, ?2, ?3, ?4)",
            params![name, invite, owner, color as u8],
        )?;
        let id = tx.last_insert_rowid();
        tx.execute("INSERT INTO members (server, user) VALUES (?1, ?2)", params![id, owner])?;
        tx.execute("INSERT INTO groups (server, name) VALUES (?1, 'General')", [id])?;
        tx.commit()?;
        Ok(id)
    }

    pub fn join_server(&self, user: &UserId, invite: &str) -> Result<ServerId> {
        let invite = invite.trim().to_ascii_uppercase();
        let id: Option<ServerId> = self
            .db
            .query_row("SELECT id FROM servers WHERE invite = ?1", [&invite], |r| r.get(0))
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

    /// Takes someone out and replaces the invite, so the one they know stops working.
    pub fn remove_member(&mut self, owner: &UserId, server: ServerId, user: &UserId) -> Result<()> {
        self.require_owner(server, owner)?;
        if self.is_owner(server, user)? {
            return Err(Refusal::OwnerCannotBeRemoved.into());
        }
        let invite = new_invite()?;
        let tx = self.db.transaction()?;
        if tx.execute("DELETE FROM members WHERE server = ?1 AND user = ?2", params![server, user])? == 0 {
            return Err(Refusal::NotAMember.into());
        }
        tx.execute("UPDATE servers SET invite = ?1 WHERE id = ?2", params![invite, server])?;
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
        let (name, invite, owner, color): (String, String, UserId, u32) = self.db.query_row(
            "SELECT name, invite, owner, color FROM servers WHERE id = ?1",
            [server],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )?;
        let color = ServerColor::ALL.get(color as usize).copied().unwrap_or_default();
        let mut q = self.db.prepare_cached("SELECT id, name FROM groups WHERE server = ?1 ORDER BY id")?;
        let groups = q
            .query_map([server], |r| {
                Ok(GroupInfo { id: r.get(0)?, name: r.get(1)?, talking_for: None, participants: Vec::new() })
            })?
            .collect::<rusqlite::Result<_>>()?;
        let mut q = self.db.prepare_cached(
            "SELECT u.id, u.name FROM members m JOIN users u ON u.id = m.user
             WHERE m.server = ?1 ORDER BY u.name COLLATE NOCASE, u.id",
        )?;
        let members = q
            .query_map([server], |r| Ok(Member { user: r.get(0)?, name: r.get(1)?, online: false }))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(ServerInfo { id: server, name, color, invite, is_owner: owner == *viewer, groups, members })
    }

    fn group_server(&self, group: GroupId) -> Result<Option<ServerId>> {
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

fn new_invite() -> Result<String> {
    let mut out = String::with_capacity(INVITE_LEN);
    while out.len() < INVITE_LEN {
        let mut byte = [0u8];
        getrandom::fill(&mut byte).map_err(|e| anyhow::anyhow!("random generator: {e}"))?;
        // Discards the remainder so every character stays equally likely.
        let limit = 256 - 256 % INVITE_ALPHABET.len();
        if (byte[0] as usize) < limit {
            out.push(INVITE_ALPHABET[byte[0] as usize % INVITE_ALPHABET.len()] as char);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANA: UserId = [1; 32];
    const BIA: UserId = [2; 32];

    fn store() -> Store {
        let s = Store::in_memory().unwrap();
        s.upsert_user(&ANA, "Ana").unwrap();
        s.upsert_user(&BIA, "Bia").unwrap();
        s
    }

    #[test]
    fn create_and_join_by_invite() {
        let mut s = store();
        let id = s.create_server(&ANA, "Home", ServerColor::Sky).unwrap();
        let info = s.server_info(id, &ANA).unwrap();
        assert!(info.is_owner);
        assert_eq!(info.color, ServerColor::Sky);
        assert_eq!(info.groups[0].name, "General");
        assert_eq!(s.join_server(&BIA, &format!(" {} ", info.invite.to_lowercase())).unwrap(), id);
        s.join_server(&BIA, &info.invite).unwrap();
        assert_eq!(s.members_of(id).unwrap().len(), 2);
        assert!(!s.server_info(id, &BIA).unwrap().is_owner);
        assert!(s.join_server(&BIA, "NOSUCHCODE").is_err());
    }

    #[test]
    fn old_database_gains_colours_without_losing_data() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE users (id BLOB PRIMARY KEY, name TEXT NOT NULL);
             CREATE TABLE servers (id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL,
                 invite TEXT NOT NULL UNIQUE, owner BLOB NOT NULL REFERENCES users(id));
             INSERT INTO users VALUES (zeroblob(32), 'Ana');
             INSERT INTO servers (name, invite, owner) VALUES ('Home', 'A', zeroblob(32)), ('Street', 'B', zeroblob(32));",
        )
        .unwrap();
        let s = Store::init(db).unwrap();
        let info = |id| s.server_info(id, &[0; 32]).unwrap();
        assert_eq!((info(1).name.as_str(), info(1).color), ("Home", ServerColor::Guava));
        assert_eq!((info(2).name.as_str(), info(2).color), ("Street", ServerColor::PassionFruit));
    }

    #[test]
    fn only_the_owner_manages() {
        let mut s = store();
        let id = s.create_server(&ANA, "Home", ServerColor::Sky).unwrap();
        let invite = s.server_info(id, &ANA).unwrap().invite;
        s.join_server(&BIA, &invite).unwrap();
        assert!(s.create_group(&BIA, id, "X").is_err());
        assert!(s.delete_server(&BIA, id).is_err());
        assert!(s.leave_server(&ANA, id).is_err());
        let g = s.create_group(&ANA, id, "Games").unwrap();
        assert!(s.delete_group(&BIA, g).is_err());
        s.delete_group(&ANA, g).unwrap();
        s.delete_server(&ANA, id).unwrap();
        assert!(s.servers_of(&BIA).unwrap().is_empty());
    }

    #[test]
    fn groups_are_for_members_only() {
        let mut s = store();
        let id = s.create_server(&ANA, "Home", ServerColor::Sky).unwrap();
        let g = s.server_info(id, &ANA).unwrap().groups[0].id;
        assert_eq!(s.group_for_member(&ANA, g).unwrap(), id);
        assert!(s.group_for_member(&BIA, g).is_err());
    }

    #[test]
    fn removing_a_member_replaces_the_invite() {
        let mut s = store();
        let id = s.create_server(&ANA, "Home", ServerColor::Sky).unwrap();
        let old = s.server_info(id, &ANA).unwrap().invite;
        s.join_server(&BIA, &old).unwrap();
        let refusal = |r: Result<()>| r.unwrap_err().downcast::<Refusal>().unwrap();
        assert_eq!(refusal(s.remove_member(&BIA, id, &ANA)), Refusal::OwnerOnly);
        assert_eq!(refusal(s.remove_member(&ANA, id, &ANA)), Refusal::OwnerCannotBeRemoved);
        assert_eq!(s.server_info(id, &ANA).unwrap().invite, old);

        s.remove_member(&ANA, id, &BIA).unwrap();
        let new = s.server_info(id, &ANA).unwrap().invite;
        assert_ne!(new, old);
        assert_eq!(s.members_of(id).unwrap(), vec![ANA]);
        assert!(s.join_server(&BIA, &old).is_err());
        s.join_server(&BIA, &new).unwrap();
        assert_eq!(refusal(s.remove_member(&ANA, id, &[9; 32])), Refusal::NotAMember);
    }
}
