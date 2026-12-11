//! Records uploaded together in one request. The id stays the same on every retry, which is how the
//! server recognises a batch it already processed when only its response got lost.

#[derive(Debug, Clone, PartialEq)]
pub struct Batch {
    pub id: String,
    pub lines: Vec<String>,
    /// When its oldest record reached the agent.
    pub created_at: f64,
}

impl Batch {
    pub fn new(lines: Vec<String>, created_at: f64, id: Option<String>) -> Self {
        Self {
            id: id.unwrap_or_else(crate::support::uuid::v4),
            lines,
            created_at,
        }
    }

    pub fn body(&self) -> String {
        let mut body = self.lines.join("\n");
        body.push('\n');

        body
    }

    /// Two halves with fresh ids, for a batch the API refused as too large.
    pub fn split(self) -> Option<(Batch, Batch)> {
        if self.lines.len() < 2 {
            return None;
        }

        let mut first = self.lines;
        let second = first.split_off(first.len() / 2);

        Some((
            Batch::new(first, self.created_at, None),
            Batch::new(second, self.created_at, None),
        ))
    }
}
