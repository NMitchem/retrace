use crate::account::Account;

/// Settlements below this amount carry no fee.
const FREE_LIMIT: i64 = 400;

fn fee_for(amount: i64) -> i64 {
    if amount < FREE_LIMIT {
        0
    } else {
        1 // ONEFEE
    }
}

pub(crate) fn charge(acct: &mut Account, amount: i64) {
    let fee = fee_for(amount);
    acct.balance -= amount + fee;
    acct.history[0] = amount;
}

/// A charged copy of the account, built in one literal.
pub(crate) fn charge_into(acct: &Account, amount: i64) -> Account {
    let fee = fee_for(amount);
    Account {
        history: acct.history,
        balance: acct.balance - amount - fee,
        pending: acct.pending,
    }
}
