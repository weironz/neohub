use super::{db_err, parse_opt_ts, parse_ts, parse_uuid};
use crate::DbPool;
use chrono::{DateTime, Utc};
use neohub_types::{format_ts_utc, new_uuid_v7, AccessTokenRecord, Result, TokenScopes, User};
use sqlx::Row;
use uuid::Uuid;

pub struct AuthStore<'a>(pub &'a DbPool);

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SshKeyRecord {
    pub id: Uuid,
    pub user_id: Uuid,
    pub name: String,
    pub public_key: String,
    pub fingerprint: String,
    pub created_at: String,
}

#[derive(Debug, Clone)]
pub struct SshKeyOwner {
    pub user_id: Uuid,
    pub username: String,
    pub is_sys_admin: bool,
}

impl<'a> AuthStore<'a> {
    pub async fn create_user(
        &self,
        username: &str,
        email: Option<&str>,
        password_hash: &str,
        is_sys_admin: bool,
    ) -> Result<User> {
        let id = new_uuid_v7();
        let now = Utc::now();
        let now_s = format_ts_utc(now);
        match self.0 {
            DbPool::Postgres(pg) => {
                let row = sqlx::query(
                    r#"
                    INSERT INTO users (id, username, email, password_hash, is_sys_admin, is_active, is_robot, description, created_at, updated_at)
                    VALUES ($1, $2, $3, $4, $5, TRUE, FALSE, NULL, $6, $6)
                    RETURNING id, username, email, password_hash, is_sys_admin, is_active, is_robot, description, created_at, updated_at
                    "#,
                )
                .bind(id)
                .bind(username)
                .bind(email)
                .bind(password_hash)
                .bind(is_sys_admin)
                .bind(now)
                .fetch_one(pg)
                .await
                .map_err(db_err)?;
                Ok(map_pg_user(&row))
            }
            DbPool::Sqlite(sq) => {
                let row = sqlx::query(
                    r#"
                    INSERT INTO users (id, username, email, password_hash, is_sys_admin, is_active, is_robot, description, created_at, updated_at)
                    VALUES (?1, ?2, ?3, ?4, ?5, 1, 0, NULL, ?6, ?6)
                    RETURNING id, username, email, password_hash, is_sys_admin, is_active, is_robot, description, created_at, updated_at
                    "#,
                )
                .bind(id.to_string())
                .bind(username)
                .bind(email)
                .bind(password_hash)
                .bind(i64::from(is_sys_admin))
                .bind(&now_s)
                .fetch_one(&sq.writer)
                .await
                .map_err(db_err)?;
                map_sqlite_user(&row)
            }
        }
    }

    pub async fn get_user_by_username(&self, username: &str) -> Result<Option<User>> {
        match self.0 {
            DbPool::Postgres(pg) => {
                let row = sqlx::query(
                    "SELECT id, username, email, password_hash, is_sys_admin, is_active, is_robot, description, created_at, updated_at FROM users WHERE username = $1",
                )
                .bind(username)
                .fetch_optional(pg)
                .await
                .map_err(db_err)?;
                Ok(row.as_ref().map(map_pg_user))
            }
            DbPool::Sqlite(sq) => {
                let row = sqlx::query(
                    "SELECT id, username, email, password_hash, is_sys_admin, is_active, is_robot, description, created_at, updated_at FROM users WHERE username = ?1",
                )
                .bind(username)
                .fetch_optional(&sq.reader)
                .await
                .map_err(db_err)?;
                row.as_ref().map(map_sqlite_user).transpose()
            }
        }
    }

    pub async fn get_user_by_id(&self, id: Uuid) -> Result<Option<User>> {
        match self.0 {
            DbPool::Postgres(pg) => {
                let row = sqlx::query(
                    "SELECT id, username, email, password_hash, is_sys_admin, is_active, is_robot, description, created_at, updated_at FROM users WHERE id = $1",
                )
                .bind(id)
                .fetch_optional(pg)
                .await
                .map_err(db_err)?;
                Ok(row.as_ref().map(map_pg_user))
            }
            DbPool::Sqlite(sq) => {
                let row = sqlx::query(
                    "SELECT id, username, email, password_hash, is_sys_admin, is_active, is_robot, description, created_at, updated_at FROM users WHERE id = ?1",
                )
                .bind(id.to_string())
                .fetch_optional(&sq.reader)
                .await
                .map_err(db_err)?;
                row.as_ref().map(map_sqlite_user).transpose()
            }
        }
    }

    pub async fn list_users(&self) -> Result<Vec<User>> {
        match self.0 {
            DbPool::Postgres(pg) => {
                let rows = sqlx::query(
                    "SELECT id, username, email, password_hash, is_sys_admin, is_active, is_robot, description, created_at, updated_at FROM users ORDER BY username ASC",
                )
                .fetch_all(pg)
                .await
                .map_err(db_err)?;
                Ok(rows.iter().map(map_pg_user).collect())
            }
            DbPool::Sqlite(sq) => {
                let rows = sqlx::query(
                    "SELECT id, username, email, password_hash, is_sys_admin, is_active, is_robot, description, created_at, updated_at FROM users ORDER BY username ASC",
                )
                .fetch_all(&sq.reader)
                .await
                .map_err(db_err)?;
                rows.iter().map(map_sqlite_user).collect()
            }
        }
    }

    pub async fn update_user_password(&self, id: Uuid, password_hash: &str) -> Result<bool> {
        let now = Utc::now();
        let affected = match self.0 {
            DbPool::Postgres(pg) => {
                sqlx::query("UPDATE users SET password_hash = $1, updated_at = $2 WHERE id = $3")
                    .bind(password_hash)
                    .bind(now)
                    .bind(id)
                    .execute(pg)
                    .await
                    .map_err(db_err)?
                    .rows_affected()
            }
            DbPool::Sqlite(sq) => {
                sqlx::query("UPDATE users SET password_hash = ?1, updated_at = ?2 WHERE id = ?3")
                    .bind(password_hash)
                    .bind(format_ts_utc(now))
                    .bind(id.to_string())
                    .execute(&sq.writer)
                    .await
                    .map_err(db_err)?
                    .rows_affected()
            }
        };
        Ok(affected > 0)
    }

    pub async fn update_user(
        &self,
        id: Uuid,
        email: Option<&str>,
        is_sys_admin: bool,
        is_active: bool,
    ) -> Result<Option<User>> {
        let now = Utc::now();
        match self.0 {
            DbPool::Postgres(pg) => {
                let row = sqlx::query(
                    r#"
                    UPDATE users
                    SET email = $1, is_sys_admin = $2, is_active = $3, updated_at = $4
                    WHERE id = $5
                    RETURNING id, username, email, password_hash, is_sys_admin, is_active, is_robot, description, created_at, updated_at
                    "#,
                )
                .bind(email)
                .bind(is_sys_admin)
                .bind(is_active)
                .bind(now)
                .bind(id)
                .fetch_optional(pg)
                .await
                .map_err(db_err)?;
                Ok(row.as_ref().map(map_pg_user))
            }
            DbPool::Sqlite(sq) => {
                let row = sqlx::query(
                    r#"
                    UPDATE users
                    SET email = ?1, is_sys_admin = ?2, is_active = ?3, updated_at = ?4
                    WHERE id = ?5
                    RETURNING id, username, email, password_hash, is_sys_admin, is_active, is_robot, description, created_at, updated_at
                    "#,
                )
                .bind(email)
                .bind(i64::from(is_sys_admin))
                .bind(i64::from(is_active))
                .bind(format_ts_utc(now))
                .bind(id.to_string())
                .fetch_optional(&sq.writer)
                .await
                .map_err(db_err)?;
                row.as_ref().map(map_sqlite_user).transpose()
            }
        }
    }

    pub async fn delete_user(&self, id: Uuid) -> Result<bool> {
        let affected = match self.0 {
            DbPool::Postgres(pg) => sqlx::query("DELETE FROM users WHERE id = $1")
                .bind(id)
                .execute(pg)
                .await
                .map_err(db_err)?
                .rows_affected(),
            DbPool::Sqlite(sq) => sqlx::query("DELETE FROM users WHERE id = ?1")
                .bind(id.to_string())
                .execute(&sq.writer)
                .await
                .map_err(db_err)?
                .rows_affected(),
        };
        Ok(affected > 0)
    }

    /// Create a robot account (CI / automation machine identity).
    ///
    /// Robots live in the `users` table with `is_robot = 1` and authenticate
    /// exclusively via scoped access tokens. The password hash is filled with
    /// a random, never-matching sentinel value so password login is impossible
    /// even before any web_auth-level guard runs.
    pub async fn create_robot(&self, username: &str, description: Option<&str>) -> Result<User> {
        let id = new_uuid_v7();
        let now = Utc::now();
        let now_s = format_ts_utc(now);
        // Not a valid Argon2 PHC string: `verify_password` always rejects it.
        let disabled_hash = format!("!disabled-robot-{}", Uuid::now_v7().simple());

        match self.0 {
            DbPool::Postgres(pg) => {
                let row = sqlx::query(
                    r#"
                    INSERT INTO users (id, username, email, password_hash, is_sys_admin, is_active, is_robot, description, created_at, updated_at)
                    VALUES ($1, $2, NULL, $3, FALSE, TRUE, TRUE, $4, $5, $5)
                    RETURNING id, username, email, password_hash, is_sys_admin, is_active, is_robot, description, created_at, updated_at
                    "#,
                )
                .bind(id)
                .bind(username)
                .bind(disabled_hash)
                .bind(description)
                .bind(now)
                .fetch_one(pg)
                .await
                .map_err(db_err)?;
                Ok(map_pg_user(&row))
            }
            DbPool::Sqlite(sq) => {
                let row = sqlx::query(
                    r#"
                    INSERT INTO users (id, username, email, password_hash, is_sys_admin, is_active, is_robot, description, created_at, updated_at)
                    VALUES (?1, ?2, NULL, ?3, 0, 1, 1, ?4, ?5, ?5)
                    RETURNING id, username, email, password_hash, is_sys_admin, is_active, is_robot, description, created_at, updated_at
                    "#,
                )
                .bind(id.to_string())
                .bind(username)
                .bind(disabled_hash)
                .bind(description)
                .bind(&now_s)
                .fetch_one(&sq.writer)
                .await
                .map_err(db_err)?;
                map_sqlite_user(&row)
            }
        }
    }

    /// List all robot accounts (`is_robot = 1`), newest first.
    pub async fn list_robots(&self) -> Result<Vec<User>> {
        match self.0 {
            DbPool::Postgres(pg) => {
                let rows = sqlx::query(
                    "SELECT id, username, email, password_hash, is_sys_admin, is_active, is_robot, description, created_at, updated_at FROM users WHERE is_robot = TRUE ORDER BY created_at DESC",
                )
                .fetch_all(pg)
                .await
                .map_err(db_err)?;
                Ok(rows.iter().map(map_pg_user).collect())
            }
            DbPool::Sqlite(sq) => {
                let rows = sqlx::query(
                    "SELECT id, username, email, password_hash, is_sys_admin, is_active, is_robot, description, created_at, updated_at FROM users WHERE is_robot = 1 ORDER BY created_at DESC",
                )
                .fetch_all(&sq.reader)
                .await
                .map_err(db_err)?;
                rows.iter().map(map_sqlite_user).collect()
            }
        }
    }

    /// Delete a robot account. Its access tokens are removed automatically by
    /// the `ON DELETE CASCADE` foreign key on `access_tokens.user_id`.
    pub async fn delete_robot(&self, id: Uuid) -> Result<bool> {
        self.delete_user(id).await
    }

    /// Count active access tokens belonging to a user (robot token badge).
    pub async fn count_tokens_for_user(&self, user_id: Uuid) -> Result<u64> {
        let n: i64 = match self.0 {
            DbPool::Postgres(pg) => {
                sqlx::query_scalar("SELECT COUNT(*) FROM access_tokens WHERE user_id = $1")
                    .bind(user_id)
                    .fetch_one(pg)
                    .await
                    .map_err(db_err)?
            }
            DbPool::Sqlite(sq) => {
                sqlx::query_scalar("SELECT COUNT(*) FROM access_tokens WHERE user_id = ?1")
                    .bind(user_id.to_string())
                    .fetch_one(&sq.reader)
                    .await
                    .map_err(db_err)?
            }
        };
        Ok(n.max(0) as u64)
    }

    /// Fetch a single access token by id (robot token ownership checks).
    pub async fn get_token_by_id(&self, id: Uuid) -> Result<Option<AccessTokenRecord>> {
        match self.0 {
            DbPool::Postgres(pg) => {
                let row = sqlx::query(
                    "SELECT id, user_id, name, token_prefix, token_sha256, scopes, expires_at, last_used_at, created_at FROM access_tokens WHERE id = $1",
                )
                .bind(id)
                .fetch_optional(pg)
                .await
                .map_err(db_err)?;
                Ok(row.as_ref().map(map_pg_token))
            }
            DbPool::Sqlite(sq) => {
                let row = sqlx::query(
                    "SELECT id, user_id, name, token_prefix, token_sha256, scopes, expires_at, last_used_at, created_at FROM access_tokens WHERE id = ?1",
                )
                .bind(id.to_string())
                .fetch_optional(&sq.reader)
                .await
                .map_err(db_err)?;
                row.as_ref().map(map_sqlite_token).transpose()
            }
        }
    }

    pub async fn create_token(
        &self,
        user_id: Option<Uuid>,
        name: &str,
        token_prefix: &str,
        token_sha256: &str,
        scopes: &TokenScopes,
        expires_at: Option<DateTime<Utc>>,
    ) -> Result<AccessTokenRecord> {
        let id = new_uuid_v7();
        let now = Utc::now();
        let now_s = format_ts_utc(now);
        let scopes_json = serde_json::to_string(scopes)
            .map_err(|e| neohub_types::NeoHubError::Internal(e.to_string()))?;
        let scopes_val = sqlx::types::Json(scopes.clone());

        match self.0 {
            DbPool::Postgres(pg) => {
                let row = sqlx::query(
                    r#"
                    INSERT INTO access_tokens (id, user_id, name, token_prefix, token_sha256, scopes, expires_at, created_at)
                    VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
                    RETURNING id, user_id, name, token_prefix, token_sha256, scopes, expires_at, last_used_at, created_at
                    "#,
                )
                .bind(id)
                .bind(user_id)
                .bind(name)
                .bind(token_prefix)
                .bind(token_sha256)
                .bind(scopes_val)
                .bind(expires_at)
                .bind(now)
                .fetch_one(pg)
                .await
                .map_err(db_err)?;
                Ok(map_pg_token(&row))
            }
            DbPool::Sqlite(sq) => {
                let row = sqlx::query(
                    r#"
                    INSERT INTO access_tokens (id, user_id, name, token_prefix, token_sha256, scopes, expires_at, created_at)
                    VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                    RETURNING id, user_id, name, token_prefix, token_sha256, scopes, expires_at, last_used_at, created_at
                    "#,
                )
                .bind(id.to_string())
                .bind(user_id.map(|u| u.to_string()))
                .bind(name)
                .bind(token_prefix)
                .bind(token_sha256)
                .bind(scopes_json)
                .bind(expires_at.map(format_ts_utc))
                .bind(&now_s)
                .fetch_one(&sq.writer)
                .await
                .map_err(db_err)?;
                map_sqlite_token(&row)
            }
        }
    }

    pub async fn get_token_by_sha256(&self, sha256: &str) -> Result<Option<AccessTokenRecord>> {
        match self.0 {
            DbPool::Postgres(pg) => {
                let row = sqlx::query(
                    "SELECT id, user_id, name, token_prefix, token_sha256, scopes, expires_at, last_used_at, created_at FROM access_tokens WHERE token_sha256 = $1",
                )
                .bind(sha256)
                .fetch_optional(pg)
                .await
                .map_err(db_err)?;
                Ok(row.as_ref().map(map_pg_token))
            }
            DbPool::Sqlite(sq) => {
                let row = sqlx::query(
                    "SELECT id, user_id, name, token_prefix, token_sha256, scopes, expires_at, last_used_at, created_at FROM access_tokens WHERE token_sha256 = ?1",
                )
                .bind(sha256)
                .fetch_optional(&sq.reader)
                .await
                .map_err(db_err)?;
                row.as_ref().map(map_sqlite_token).transpose()
            }
        }
    }

    pub async fn touch_token(&self, id: Uuid) -> Result<()> {
        let now = Utc::now();
        match self.0 {
            DbPool::Postgres(pg) => {
                sqlx::query("UPDATE access_tokens SET last_used_at = $1 WHERE id = $2")
                    .bind(now)
                    .bind(id)
                    .execute(pg)
                    .await
                    .map_err(db_err)?;
            }
            DbPool::Sqlite(sq) => {
                sqlx::query("UPDATE access_tokens SET last_used_at = ?1 WHERE id = ?2")
                    .bind(format_ts_utc(now))
                    .bind(id.to_string())
                    .execute(&sq.writer)
                    .await
                    .map_err(db_err)?;
            }
        }
        Ok(())
    }

    pub async fn list_tokens(&self) -> Result<Vec<AccessTokenRecord>> {
        match self.0 {
            DbPool::Postgres(pg) => {
                let rows = sqlx::query(
                    "SELECT id, user_id, name, token_prefix, token_sha256, scopes, expires_at, last_used_at, created_at FROM access_tokens ORDER BY created_at DESC",
                )
                .fetch_all(pg)
                .await
                .map_err(db_err)?;
                Ok(rows.iter().map(map_pg_token).collect())
            }
            DbPool::Sqlite(sq) => {
                let rows = sqlx::query(
                    "SELECT id, user_id, name, token_prefix, token_sha256, scopes, expires_at, last_used_at, created_at FROM access_tokens ORDER BY created_at DESC",
                )
                .fetch_all(&sq.reader)
                .await
                .map_err(db_err)?;
                rows.iter().map(map_sqlite_token).collect()
            }
        }
    }

    /// List access tokens belonging to a single user, newest first
    /// (self-service "my tokens" view).
    pub async fn list_tokens_for_user(&self, user_id: Uuid) -> Result<Vec<AccessTokenRecord>> {
        match self.0 {
            DbPool::Postgres(pg) => {
                let rows = sqlx::query(
                    "SELECT id, user_id, name, token_prefix, token_sha256, scopes, expires_at, last_used_at, created_at FROM access_tokens WHERE user_id = $1 ORDER BY created_at DESC",
                )
                .bind(user_id)
                .fetch_all(pg)
                .await
                .map_err(db_err)?;
                Ok(rows.iter().map(map_pg_token).collect())
            }
            DbPool::Sqlite(sq) => {
                let rows = sqlx::query(
                    "SELECT id, user_id, name, token_prefix, token_sha256, scopes, expires_at, last_used_at, created_at FROM access_tokens WHERE user_id = ?1 ORDER BY created_at DESC",
                )
                .bind(user_id.to_string())
                .fetch_all(&sq.reader)
                .await
                .map_err(db_err)?;
                rows.iter().map(map_sqlite_token).collect()
            }
        }
    }

    pub async fn delete_token(&self, id: Uuid) -> Result<bool> {
        let affected = match self.0 {
            DbPool::Postgres(pg) => sqlx::query("DELETE FROM access_tokens WHERE id = $1")
                .bind(id)
                .execute(pg)
                .await
                .map_err(db_err)?
                .rows_affected(),
            DbPool::Sqlite(sq) => sqlx::query("DELETE FROM access_tokens WHERE id = ?1")
                .bind(id.to_string())
                .execute(&sq.writer)
                .await
                .map_err(db_err)?
                .rows_affected(),
        };
        Ok(affected > 0)
    }

    /// Insert a user SSH public key. `public_key` is stored normalized
    /// (`type base64` without comment). Duplicate fingerprints fail with
    /// `NeoHubError::Conflict`.
    pub async fn create_ssh_key(
        &self,
        user_id: Uuid,
        name: &str,
        public_key: &str,
        fingerprint: &str,
    ) -> Result<()> {
        let id = new_uuid_v7();
        let now = Utc::now();
        let now_s = format_ts_utc(now);
        match self.0 {
            DbPool::Postgres(pg) => {
                sqlx::query(
                    "INSERT INTO user_ssh_keys (id, user_id, name, public_key, fingerprint, created_at) VALUES ($1, $2, $3, $4, $5, $6)",
                )
                .bind(id)
                .bind(user_id)
                .bind(name)
                .bind(public_key)
                .bind(fingerprint)
                .bind(now)
                .execute(pg)
                .await
                .map_err(map_ssh_key_db_err)?;
            }
            DbPool::Sqlite(sq) => {
                sqlx::query(
                    "INSERT INTO user_ssh_keys (id, user_id, name, public_key, fingerprint, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                )
                .bind(id.to_string())
                .bind(user_id.to_string())
                .bind(name)
                .bind(public_key)
                .bind(fingerprint)
                .bind(&now_s)
                .execute(&sq.writer)
                .await
                .map_err(map_ssh_key_db_err)?;
            }
        }
        Ok(())
    }

    /// List SSH keys belonging to `user_id`, newest first.
    pub async fn list_ssh_keys_for_user(&self, user_id: Uuid) -> Result<Vec<SshKeyRecord>> {
        match self.0 {
            DbPool::Postgres(pg) => {
                let rows = sqlx::query(
                    "SELECT id, user_id, name, public_key, fingerprint, created_at FROM user_ssh_keys WHERE user_id = $1 ORDER BY created_at DESC",
                )
                .bind(user_id)
                .fetch_all(pg)
                .await
                .map_err(db_err)?;
                rows.iter().map(map_pg_ssh_key).collect()
            }
            DbPool::Sqlite(sq) => {
                let rows = sqlx::query(
                    "SELECT id, user_id, name, public_key, fingerprint, created_at FROM user_ssh_keys WHERE user_id = ?1 ORDER BY created_at DESC",
                )
                .bind(user_id.to_string())
                .fetch_all(&sq.reader)
                .await
                .map_err(db_err)?;
                rows.iter().map(map_sqlite_ssh_key).collect()
            }
        }
    }

    /// Delete an SSH key only if it belongs to `user_id`. Returns `true` when a row was removed.
    pub async fn delete_ssh_key_for_user(&self, user_id: Uuid, key_id: Uuid) -> Result<bool> {
        let affected = match self.0 {
            DbPool::Postgres(pg) => {
                sqlx::query("DELETE FROM user_ssh_keys WHERE id = $1 AND user_id = $2")
                    .bind(key_id)
                    .bind(user_id)
                    .execute(pg)
                    .await
                    .map_err(db_err)?
                    .rows_affected()
            }
            DbPool::Sqlite(sq) => {
                sqlx::query("DELETE FROM user_ssh_keys WHERE id = ?1 AND user_id = ?2")
                    .bind(key_id.to_string())
                    .bind(user_id.to_string())
                    .execute(&sq.writer)
                    .await
                    .map_err(db_err)?
                    .rows_affected()
            }
        };
        Ok(affected > 0)
    }

    /// Look up the active owner of a globally unique SSH public key fingerprint.
    pub async fn find_user_id_by_ssh_fingerprint(
        &self,
        fingerprint: &str,
    ) -> Result<Option<SshKeyOwner>> {
        match self.0 {
            DbPool::Postgres(pg) => {
                let row = sqlx::query(
                    "SELECT u.id AS user_id, u.username, u.is_sys_admin FROM user_ssh_keys k JOIN users u ON u.id = k.user_id WHERE k.fingerprint = $1 AND u.is_active = TRUE",
                )
                .bind(fingerprint)
                .fetch_optional(pg)
                .await
                .map_err(db_err)?;
                Ok(row.as_ref().map(|r| SshKeyOwner {
                    user_id: r.get("user_id"),
                    username: r.get("username"),
                    is_sys_admin: r.get("is_sys_admin"),
                }))
            }
            DbPool::Sqlite(sq) => {
                let row = sqlx::query(
                    "SELECT u.id AS user_id, u.username, u.is_sys_admin FROM user_ssh_keys k JOIN users u ON u.id = k.user_id WHERE k.fingerprint = ?1 AND u.is_active = 1",
                )
                .bind(fingerprint)
                .fetch_optional(&sq.reader)
                .await
                .map_err(db_err)?;
                row.as_ref()
                    .map(|r| -> Result<SshKeyOwner> {
                        let id_s: String = r.get("user_id");
                        let admin: i64 = r.get("is_sys_admin");
                        Ok(SshKeyOwner {
                            user_id: parse_uuid(&id_s)?,
                            username: r.get("username"),
                            is_sys_admin: admin != 0,
                        })
                    })
                    .transpose()
            }
        }
    }
}

fn map_pg_user(row: &sqlx::postgres::PgRow) -> User {
    User {
        id: row.get("id"),
        username: row.get("username"),
        email: row.get("email"),
        password_hash: row.get("password_hash"),
        is_sys_admin: row.get("is_sys_admin"),
        is_active: row.get("is_active"),
        is_robot: row.get("is_robot"),
        description: row.get("description"),
        created_at: row.get("created_at"),
        updated_at: row.get("updated_at"),
    }
}

fn map_sqlite_user(row: &sqlx::sqlite::SqliteRow) -> Result<User> {
    let id_s: String = row.get("id");
    let is_admin: i64 = row.get("is_sys_admin");
    let is_active: i64 = row.get("is_active");
    let is_robot: i64 = row.get("is_robot");
    let created_s: String = row.get("created_at");
    let updated_s: String = row.get("updated_at");
    Ok(User {
        id: parse_uuid(&id_s)?,
        username: row.get("username"),
        email: row.get("email"),
        password_hash: row.get("password_hash"),
        is_sys_admin: is_admin != 0,
        is_active: is_active != 0,
        is_robot: is_robot != 0,
        description: row.get("description"),
        created_at: parse_ts(&created_s)?,
        updated_at: parse_ts(&updated_s)?,
    })
}

fn map_pg_token(row: &sqlx::postgres::PgRow) -> AccessTokenRecord {
    let scopes: sqlx::types::Json<TokenScopes> = row.get("scopes");
    AccessTokenRecord {
        id: row.get("id"),
        user_id: row.get("user_id"),
        name: row.get("name"),
        token_prefix: row.get("token_prefix"),
        token_sha256: row.get("token_sha256"),
        scopes: scopes.0,
        expires_at: row.get("expires_at"),
        last_used_at: row.get("last_used_at"),
        created_at: row.get("created_at"),
    }
}

#[cfg(test)]
mod ssh_key_tests {
    use super::*;
    use crate::Database;

    #[tokio::test]
    async fn ssh_key_crud_and_fingerprint_lookup_on_sqlite() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let url = format!("sqlite://{}/ssh.db?mode=rwc", tmp.path().display());
        let db = Database::connect_and_migrate(&url, 2, 2)
            .await
            .expect("connect_and_migrate");

        let u1 = db
            .auth()
            .create_user("alice", None, "!disabled-test", false)
            .await
            .unwrap();
        let u2 = db
            .auth()
            .create_user("bob", None, "!disabled-test", false)
            .await
            .unwrap();

        db.auth()
            .create_ssh_key(u1.id, "laptop", "ssh-ed25519 AAAA1", "SHA256:fp1")
            .await
            .unwrap();
        // Duplicate fingerprint for another user must fail with Conflict.
        let dup = db
            .auth()
            .create_ssh_key(u2.id, "other", "ssh-ed25519 AAAA2", "SHA256:fp1")
            .await;
        assert!(matches!(dup, Err(neohub_types::NeoHubError::Conflict(_))));

        let list1 = db.auth().list_ssh_keys_for_user(u1.id).await.unwrap();
        assert_eq!(list1.len(), 1);
        assert_eq!(list1[0].name, "laptop");
        assert_eq!(list1[0].public_key, "ssh-ed25519 AAAA1");
        assert!(db
            .auth()
            .list_ssh_keys_for_user(u2.id)
            .await
            .unwrap()
            .is_empty());

        let owner = db
            .auth()
            .find_user_id_by_ssh_fingerprint("SHA256:fp1")
            .await
            .unwrap()
            .expect("owner exists");
        assert_eq!(owner.user_id, u1.id);
        assert_eq!(owner.username, "alice");
        assert!(!owner.is_sys_admin);
        assert!(db
            .auth()
            .find_user_id_by_ssh_fingerprint("SHA256:missing")
            .await
            .unwrap()
            .is_none());

        // Ownership enforced on delete.
        assert!(!db
            .auth()
            .delete_ssh_key_for_user(u2.id, list1[0].id)
            .await
            .unwrap());
        assert!(db
            .auth()
            .delete_ssh_key_for_user(u1.id, list1[0].id)
            .await
            .unwrap());
        assert!(db
            .auth()
            .list_ssh_keys_for_user(u1.id)
            .await
            .unwrap()
            .is_empty());
    }
}

fn map_ssh_key_db_err(e: sqlx::Error) -> neohub_types::NeoHubError {
    if let sqlx::Error::Database(dbe) = &e {
        let code = dbe.code();
        if code.as_deref() == Some("23505") || dbe.message().contains("UNIQUE constraint failed") {
            return neohub_types::NeoHubError::Conflict(
                "SSH public key fingerprint is already registered".into(),
            );
        }
    }
    db_err(e)
}

fn map_pg_ssh_key(row: &sqlx::postgres::PgRow) -> Result<SshKeyRecord> {
    let created: DateTime<Utc> = row.get("created_at");
    Ok(SshKeyRecord {
        id: row.get("id"),
        user_id: row.get("user_id"),
        name: row.get("name"),
        public_key: row.get("public_key"),
        fingerprint: row.get("fingerprint"),
        created_at: created.to_rfc3339(),
    })
}

fn map_sqlite_ssh_key(row: &sqlx::sqlite::SqliteRow) -> Result<SshKeyRecord> {
    let id_s: String = row.get("id");
    let user_s: String = row.get("user_id");
    let created_s: String = row.get("created_at");
    Ok(SshKeyRecord {
        id: parse_uuid(&id_s)?,
        user_id: parse_uuid(&user_s)?,
        name: row.get("name"),
        public_key: row.get("public_key"),
        fingerprint: row.get("fingerprint"),
        created_at: created_s,
    })
}

fn map_sqlite_token(row: &sqlx::sqlite::SqliteRow) -> Result<AccessTokenRecord> {
    let id_s: String = row.get("id");
    let user_s: Option<String> = row.get("user_id");
    let scopes_s: String = row.get("scopes");
    let expires_s: Option<String> = row.get("expires_at");
    let last_s: Option<String> = row.get("last_used_at");
    let created_s: String = row.get("created_at");
    let scopes: TokenScopes = serde_json::from_str(&scopes_s).unwrap_or_default();
    Ok(AccessTokenRecord {
        id: parse_uuid(&id_s)?,
        user_id: user_s.as_deref().map(parse_uuid).transpose()?,
        name: row.get("name"),
        token_prefix: row.get("token_prefix"),
        token_sha256: row.get("token_sha256"),
        scopes,
        expires_at: parse_opt_ts(expires_s),
        last_used_at: parse_opt_ts(last_s),
        created_at: parse_ts(&created_s)?,
    })
}
