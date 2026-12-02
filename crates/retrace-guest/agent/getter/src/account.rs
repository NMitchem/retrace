/// An account with a running history: over 128 bytes, so moving one by value goes through `memcpy`.
pub struct Account {
    pub(crate) balance: i64,
    pub(crate) history: [i64; 16],
    pub(crate) pending: i64,
}

impl Account {
    pub fn new(balance: i64) -> Self {
        Account { balance, history: [0; 16], pending: 0 }
    }

    pub fn balance(&self) -> i64 {
        self.balance
    }

    /// The balance with what is pending.
    pub fn total(&self) -> i64 {
        self.balance + self.pending
    }

    /// A copy of the account, history and all.
    pub fn snapshot(&self) -> Account {
        Account { balance: self.balance, history: self.history, pending: self.pending }
    }
}
