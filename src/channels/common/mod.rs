pub mod busy;
pub mod config;
pub(crate) mod db;
pub mod service_migrate;
pub mod stt;

pub(crate) const FIFO_INBOX_INDEXES: &str = "
CREATE INDEX IF NOT EXISTS inbox_queued_idx ON inbox(created, id) WHERE state='queued';
CREATE INDEX IF NOT EXISTS inbox_running_idx ON inbox(conversation) WHERE state='running';
";

pub(crate) const RETRY_INBOX_INDEXES: &str = "
CREATE INDEX IF NOT EXISTS inbox_queued_idx ON inbox(created) WHERE state='queued';
CREATE INDEX IF NOT EXISTS inbox_running_idx ON inbox(conversation) WHERE state='running';
CREATE INDEX IF NOT EXISTS inbox_queued_conversation_idx ON inbox(conversation, created)
    WHERE state='queued';
";

pub(crate) const DELIVERY_INDEXES: &str = "
CREATE INDEX IF NOT EXISTS inbox_pending_idx ON inbox(conversation, state)
    WHERE state IN ('queued','running','delivery');
CREATE INDEX IF NOT EXISTS outbox_pending_idx ON outbox(id, part) WHERE message_id IS NULL;
";
