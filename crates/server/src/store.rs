//! Pessoas, servidores e grupos em SQLite. Quem está falando fica só em memória (`lib.rs`).

use anyhow::{Context, Result, bail};
use rusqlite::{Connection, OptionalExtension, params};
use std::path::Path;
use vozerio_protocol::{GroupId, GroupInfo, Member, ServerColor, ServerId, ServerInfo, UserId};

const MAX_SERVERS_PER_USER: i64 = 50;
const MAX_GROUPS_PER_SERVER: i64 = 50;
/// Sem caracteres que se confundem (0/O, 1/I/L).
const INVITE_ALPHABET: &[u8; 31] = b"ABCDEFGHJKMNPQRSTUVWXYZ23456789";
const INVITE_LEN: usize = 10;

pub struct Store {
    db: Connection,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        let db = Connection::open(path).with_context(|| format!("abrindo {}", path.display()))?;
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
        // Bancos criados antes de os servidores terem cor.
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
        tx.execute("INSERT INTO groups (server, name) VALUES (?1, 'Geral')", [id])?;
        tx.commit()?;
        Ok(id)
    }

    pub fn join_server(&self, user: &UserId, invite: &str) -> Result<ServerId> {
        let invite = invite.trim().to_ascii_uppercase();
        let id: Option<ServerId> = self
            .db
            .query_row("SELECT id FROM servers WHERE invite = ?1", [&invite], |r| r.get(0))
            .optional()?;
        let Some(id) = id else { bail!("Convite não encontrado.") };
        if !self.is_member(id, user)? {
            self.check_server_limit(user)?;
            self.db.execute("INSERT INTO members (server, user) VALUES (?1, ?2)", params![id, user])?;
        }
        Ok(id)
    }

    /// `false`: a pessoa não estava nele, e nada mudou.
    pub fn leave_server(&self, user: &UserId, server: ServerId) -> Result<bool> {
        if self.is_owner(server, user)? {
            bail!("Quem criou o servidor não pode sair dele; apague o servidor.");
        }
        Ok(self.db.execute("DELETE FROM members WHERE server = ?1 AND user = ?2", params![server, user])? > 0)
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
        if count >= MAX_GROUPS_PER_SERVER {
            bail!("Este servidor já tem {MAX_GROUPS_PER_SERVER} grupos.");
        }
        self.db.execute("INSERT INTO groups (server, name) VALUES (?1, ?2)", params![server, name])?;
        Ok(self.db.last_insert_rowid())
    }

    pub fn delete_group(&self, user: &UserId, group: GroupId) -> Result<ServerId> {
        let Some(server) = self.group_server(group)? else { bail!("Grupo não encontrado.") };
        self.require_owner(server, user)?;
        self.db.execute("DELETE FROM groups WHERE id = ?1", [group])?;
        Ok(server)
    }

    /// Servidor do grupo, se a pessoa puder entrar nele.
    pub fn group_for_member(&self, user: &UserId, group: GroupId) -> Result<ServerId> {
        match self.group_server(group)? {
            Some(server) if self.is_member(server, user)? => Ok(server),
            _ => bail!("Grupo não encontrado."),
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

    /// Dados gravados do servidor; presença (`online`, `participants`) é preenchida por quem chama.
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
            bail!("Só quem criou o servidor pode fazer isso.");
        }
        Ok(())
    }

    fn check_server_limit(&self, user: &UserId) -> Result<()> {
        let count: i64 =
            self.db.query_row("SELECT COUNT(*) FROM members WHERE user = ?1", [user], |r| r.get(0))?;
        if count >= MAX_SERVERS_PER_USER {
            bail!("Você já participa de {MAX_SERVERS_PER_USER} servidores.");
        }
        Ok(())
    }
}

fn new_invite() -> Result<String> {
    let mut out = String::with_capacity(INVITE_LEN);
    while out.len() < INVITE_LEN {
        let mut byte = [0u8];
        getrandom::fill(&mut byte).map_err(|e| anyhow::anyhow!("gerador aleatório: {e}"))?;
        // Descarta a sobra para manter todos os caracteres igualmente prováveis.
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
    fn criar_e_entrar_por_convite() {
        let mut s = store();
        let id = s.create_server(&ANA, "Casa", ServerColor::Ceu).unwrap();
        let info = s.server_info(id, &ANA).unwrap();
        assert!(info.is_owner);
        assert_eq!(info.color, ServerColor::Ceu);
        assert_eq!(info.groups[0].name, "Geral");
        assert_eq!(s.join_server(&BIA, &format!(" {} ", info.invite.to_lowercase())).unwrap(), id);
        s.join_server(&BIA, &info.invite).unwrap();
        assert_eq!(s.members_of(id).unwrap().len(), 2);
        assert!(!s.server_info(id, &BIA).unwrap().is_owner);
        assert!(s.join_server(&BIA, "NAOEXISTE").is_err());
    }

    #[test]
    fn banco_antigo_ganha_cores_sem_perder_dados() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE users (id BLOB PRIMARY KEY, name TEXT NOT NULL);
             CREATE TABLE servers (id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL,
                 invite TEXT NOT NULL UNIQUE, owner BLOB NOT NULL REFERENCES users(id));
             INSERT INTO users VALUES (zeroblob(32), 'Ana');
             INSERT INTO servers (name, invite, owner) VALUES ('Casa', 'A', zeroblob(32)), ('Rua', 'B', zeroblob(32));",
        )
        .unwrap();
        let s = Store::init(db).unwrap();
        let info = |id| s.server_info(id, &[0; 32]).unwrap();
        assert_eq!((info(1).name.as_str(), info(1).color), ("Casa", ServerColor::Goiaba));
        assert_eq!((info(2).name.as_str(), info(2).color), ("Rua", ServerColor::Maracuja));
    }

    #[test]
    fn so_dono_administra() {
        let mut s = store();
        let id = s.create_server(&ANA, "Casa", ServerColor::Ceu).unwrap();
        let invite = s.server_info(id, &ANA).unwrap().invite;
        s.join_server(&BIA, &invite).unwrap();
        assert!(s.create_group(&BIA, id, "X").is_err());
        assert!(s.delete_server(&BIA, id).is_err());
        assert!(s.leave_server(&ANA, id).is_err());
        let g = s.create_group(&ANA, id, "Jogos").unwrap();
        assert!(s.delete_group(&BIA, g).is_err());
        s.delete_group(&ANA, g).unwrap();
        s.delete_server(&ANA, id).unwrap();
        assert!(s.servers_of(&BIA).unwrap().is_empty());
    }

    #[test]
    fn grupo_e_restrito_a_membros() {
        let mut s = store();
        let id = s.create_server(&ANA, "Casa", ServerColor::Ceu).unwrap();
        let g = s.server_info(id, &ANA).unwrap().groups[0].id;
        assert_eq!(s.group_for_member(&ANA, g).unwrap(), id);
        assert!(s.group_for_member(&BIA, g).is_err());
    }
}
