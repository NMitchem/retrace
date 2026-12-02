//! An account whose balance is read through a getter.
mod account;
mod fees;

pub use account::Account;

pub fn make_and_charge() -> Account {
    let mut acct = Account::new(500);
    fees::charge(&mut acct, 400);
    acct
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn getter_fails() {
        let mut acct = Account::new(500);
        fees::charge(&mut acct, 400);
        assert_eq!(acct.balance(), 100);
    }

    #[test]
    fn moved_fails() {
        let snap = make_and_charge();
        assert_eq!(snap.balance, 100);
    }

    #[test]
    fn literal_fails() {
        let acct = Account::new(500);
        let charged = fees::charge_into(&acct, 400);
        assert_eq!(charged.balance, 100);
    }

    #[test]
    fn total_fails() {
        let mut acct = Account::new(500);
        fees::charge(&mut acct, 400);
        assert_eq!(
            acct.total(),
            100,
            "the total after the charge"
        );
    }
}
