-- Build step 2: accounts and sessions (WEBSITE_SPEC.md sections 3 and 9).
-- `account` is the spec entity. Passwords and sessions are separate tables so the entity stays as specified.

CREATE TABLE account (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    display_name text NOT NULL,
    -- Stored normalized (trimmed, lowercase; account_rules::normalize_email). One account per email:
    -- sign-up inserts with ON CONFLICT DO NOTHING, so a repeated sign-up never makes a second account.
    email text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT account_email_unique UNIQUE (email),
    CONSTRAINT account_email_is_normalized CHECK (email = lower(btrim(email)))
);

-- Argon2id hash with its own parameters (password_hashing.rs), so parameters can be raised later.
CREATE TABLE account_password (
    account_id bigint PRIMARY KEY REFERENCES account (id) ON DELETE CASCADE,
    algorithm text NOT NULL,
    memory_kib integer NOT NULL,
    iterations integer NOT NULL,
    parallelism integer NOT NULL,
    salt bytea NOT NULL,
    hash bytea NOT NULL,
    updated_at timestamptz NOT NULL DEFAULT now()
);

-- One row per signed-in browser. Only the SHA-256 of the cookie token is stored (session_tokens.rs).
CREATE TABLE account_session (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    account_id bigint NOT NULL REFERENCES account (id) ON DELETE CASCADE,
    token_sha256 bytea NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    expires_at timestamptz NOT NULL,
    CONSTRAINT account_session_token_unique UNIQUE (token_sha256)
);

CREATE INDEX account_session_by_account ON account_session (account_id);
