//! M67 (D8): what one debugger command knows about the recordings of a run. A command that follows a value into another
//! program's recording opens several recordings, one after another (a process holds one VM, so one is live at a time), and
//! asks the same questions of each again and again: which connections did it note, which bytes did it send. Each is
//! answered once. A recording is decoded the first time anything asks for it, and indexed (one replay, for the stream
//! index) the first time its sends are asked for; the decoded trace is a cheap clone (the events are shared), so every
//! debugger that opens the recording starts its checkpoint cache from the same one.
//!
//! A recording that cannot be decoded, or does not replay, is held as the failure it gave, and is not tried again within
//! the command: asking twice costs nothing and says the same words. Nothing here is written to a trace or read by a replay
//! decision; it only informs what the debugger prints.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use retrace_core::{DecodedTrace, ReplaySession};
use retrace_trace::{AcceptFrom, ConnAddrs, ConnectVerdict, Event, NetNote};

use crate::streams::StreamIndex;

/// What was learned about one recording, each part the first time it was asked for.
#[derive(Default)]
struct Entry {
    decoded: Option<Result<DecodedTrace, String>>,
    index: Option<Result<Rc<StreamIndex>, String>>,
    connections: Option<Rc<Vec<ConnAddrs>>>,
}

/// The recordings of one run that a command has looked at, by path. Two spellings of one file are one entry (the key is the
/// canonical path, or the path as given when the file cannot be resolved), and nothing printed comes from the key: callers
/// keep the path they were given.
#[derive(Default)]
pub struct Recordings {
    entries: BTreeMap<PathBuf, Entry>,
    decodes: usize,
    indexes: usize,
}

/// A command's recordings, shared by every debugger it opens. A borrow lasts for the one call it is made for and ends with it: the
/// code that calls into `Recordings` (a debugger opening a recording, the search for a peer) calls into it again later, so a borrow
/// held across such a call would panic. `Recordings` itself never calls back out.
pub type Shared = Rc<RefCell<Recordings>>;

pub(crate) fn key_of(p: &Path) -> PathBuf { std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf()) }

impl Recordings {
    pub fn shared() -> Shared { Rc::new(RefCell::new(Recordings::default())) }

    /// The recording at `p`, decoded on the first ask. A failure is held and given again, in the same words, without reading
    /// the file again.
    pub fn decoded(&mut self, p: &Path) -> Result<DecodedTrace, String> {
        let key = key_of(p);
        if let Some(held) = self.entries.get(&key).and_then(|e| e.decoded.clone()) { return held; }
        self.decodes += 1;
        let loaded = DecodedTrace::load(p);
        self.entries.entry(key).or_default().decoded = Some(loaded.clone());
        loaded
    }

    /// The stream index of the recording at `p`: one replay of it, the first time. No VM may be live in this process, so a
    /// caller that holds a session releases it first and puts its cursor back after. The error is the recording's own, as
    /// the decode or the replay worded it, with no path in front: a caller that names the recording adds its own.
    pub fn index(&mut self, p: &Path) -> Result<Rc<StreamIndex>, String> {
        let key = key_of(p);
        if let Some(held) = self.entries.get(&key).and_then(|e| e.index.clone()) { return held; }
        let built = match self.decoded(p) {
            Err(e) => Err(e),
            Ok(t) => {
                self.indexes += 1;
                ReplaySession::open_decoded(&t).and_then(StreamIndex::of_session).map(Rc::new)
            }
        };
        self.entries.entry(key).or_default().index = Some(built.clone());
        built
    }

    /// Whether the index of the recording at `p` is already held, as an index or as the failure it gave: asking for it then needs no VM.
    pub fn has_index(&self, p: &Path) -> bool { self.entries.get(&key_of(p)).is_some_and(|e| e.index.is_some()) }

    /// The connections to another program that the recording at `p` noted, in the order it noted them, each at an `accept` or a
    /// `connect`. None for a recording that cannot be decoded: it holds no connection anyone can name.
    ///
    /// A recording that noted none is no candidate for anything a run asks about a connection, and a run of many programs has many of them:
    /// its decoded events, which carry its whole memory, are let go after this look, and only its (empty) answer is kept. If it is asked for
    /// again, which only opening it does, it is decoded again. A decode that something else had already asked for is not this look's to let go.
    pub fn connections(&mut self, p: &Path) -> Rc<Vec<ConnAddrs>> {
        let key = key_of(p);
        if let Some(held) = self.entries.get(&key).and_then(|e| e.connections.clone()) { return held; }
        // Only a decode this look made is let go below: an earlier caller that paid for it (the parent's, read for who killed a child) still has it.
        let had_decode = self.entries.get(&key).is_some_and(|e| e.decoded.is_some());
        let noted: Rc<Vec<ConnAddrs>> = Rc::new(match self.decoded(p) {
            Ok(t) => t.events().iter().filter_map(|e| match e {
                Event::Syscall { net: Some(NetNote::Accepted(AcceptFrom::Outside { conn }) | NetNote::Connect(ConnectVerdict::Outside { conn })), .. } => Some(conn.clone()),
                _ => None,
            }).collect(),
            Err(_) => Vec::new(),
        });
        let entry = self.entries.entry(key).or_default();
        entry.connections = Some(noted.clone());
        if noted.is_empty() && !had_decode && entry.decoded.as_ref().is_some_and(Result::is_ok) { entry.decoded = None; }
        noted
    }

    /// How many recordings were decoded, and how many indexed, so far. A recording that failed either is counted once, as
    /// the work it took to find out.
    #[cfg(test)]
    pub fn work(&self) -> (usize, usize) { (self.decodes, self.indexes) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("retrace-recordings-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn conn(local: u8, peer: u8) -> ConnAddrs {
        let sa = |p: u8| { let mut v = vec![16, 2, 0x13, p, 127, 0, 0, 1]; v.resize(16, 0); v };
        ConnAddrs { local: sa(local), peer: sa(peer) }
    }

    /// A recording with no program behind it: calls that carry notes, which is all `connections` reads.
    fn recording_with(path: &Path, notes: Vec<NetNote>) {
        let mut w = retrace_trace::Writer::create(path).unwrap();
        for net in notes {
            w.append(&Event::Syscall { num: 30, args: [0; 8], ret: 5, ret1: 0, err: false, writes: vec![], thread: 0, clock: 0, net: Some(net) }).unwrap();
        }
    }

    #[test]
    fn a_recording_is_decoded_once_and_its_connections_are_the_accepts_and_connects_it_noted() {
        let d = scratch("conns");
        let t = d.join("t.retrace");
        recording_with(&t, vec![
            NetNote::Connect(ConnectVerdict::Outside { conn: conn(1, 2) }),
            NetNote::Accepted(AcceptFrom::Outside { conn: conn(3, 4) }),
        ]);
        let mut run = Recordings::default();
        let before = retrace_trace::decode_count();
        assert_eq!(*run.connections(&t), vec![conn(1, 2), conn(3, 4)], "in the order noted");
        assert_eq!(*run.connections(&t), vec![conn(1, 2), conn(3, 4)]);
        assert_eq!(run.decoded(&t).unwrap().events().len(), 2);
        assert_eq!(run.work(), (1, 0));
        assert_eq!(retrace_trace::decode_count() - before, 1, "the file was read once");
        // The same list, not a copy of it, however often it is asked.
        assert!(Rc::ptr_eq(&run.connections(&t), &run.connections(&t)));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A recording with calls but no connection to another program, which a run of many programs has many of: after the look its events are
    /// let go and its empty list stays, so asking again for the list costs nothing and asking for the recording reads it again.
    #[test]
    fn a_recording_that_noted_no_connection_is_let_go_after_the_look() {
        let d = scratch("letgo");
        let plain = d.join("plain.retrace");
        {
            let mut w = retrace_trace::Writer::create(&plain).unwrap();
            w.append(&Event::Syscall { num: 4, args: [0; 8], ret: 1, ret1: 0, err: false, writes: vec![], thread: 0, clock: 0, net: None }).unwrap();
        }
        let held = d.join("held.retrace");
        recording_with(&held, vec![NetNote::Connect(ConnectVerdict::Outside { conn: conn(1, 2) })]);
        let mut run = Recordings::default();
        let before = retrace_trace::decode_count();
        assert!(run.connections(&plain).is_empty());
        assert!(Rc::ptr_eq(&run.connections(&plain), &run.connections(&plain)), "the empty list stays, the same one each time");
        assert_eq!(run.work().0, 1, "looked at once");
        // One that noted a connection keeps what was decoded: it is a candidate, and will be opened.
        assert_eq!(run.connections(&held).len(), 1);
        run.decoded(&held).unwrap();
        assert_eq!(run.work().0, 2);
        assert_eq!(retrace_trace::decode_count() - before, 2);
        // The first is read again when something asks for it, which only opening it does.
        assert_eq!(run.decoded(&plain).unwrap().events().len(), 1);
        assert_eq!(run.work().0, 3);
        assert_eq!(retrace_trace::decode_count() - before, 3);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A decode that an earlier caller asked for (the parent's, read for who killed a child) is not the connection look's to drop: the
    /// recording is read once however the two calls are ordered.
    #[test]
    fn a_decode_someone_else_asked_for_is_kept_when_the_recording_noted_no_connection() {
        let d = scratch("kept");
        let plain = d.join("plain.retrace");
        recording_with(&plain, vec![]);
        let mut run = Recordings::default();
        let before = retrace_trace::decode_count();
        run.decoded(&plain).unwrap();
        assert!(run.connections(&plain).is_empty());
        run.decoded(&plain).unwrap();
        assert_eq!(run.work().0, 1, "decoded once");
        assert_eq!(retrace_trace::decode_count() - before, 1, "the file was read once");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn two_spellings_of_one_recording_are_one_entry() {
        let d = scratch("spellings");
        let t = d.join("t.retrace");
        recording_with(&t, vec![]);
        std::fs::create_dir_all(d.join("sub")).unwrap();
        let mut run = Recordings::default();
        run.decoded(&t).unwrap();
        run.decoded(&d.join("sub").join("..").join("t.retrace")).unwrap();
        run.decoded(&d.join(".").join("t.retrace")).unwrap();
        assert_eq!(run.work().0, 1);
        // A link to it is the same file, too.
        let link = d.join("link.retrace");
        std::os::unix::fs::symlink(&t, &link).unwrap();
        run.decoded(&link).unwrap();
        assert_eq!(run.work().0, 1);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// What a recording that cannot be read gave is what the run keeps: the same error in the same words, no second attempt, and no
    /// connection to name. A recording that decodes but does not replay (this one has no opening snapshot) is held the same way, and
    /// reaches no VM.
    #[test]
    fn a_failure_is_held_and_not_tried_again() {
        let d = scratch("failures");
        let mut run = Recordings::default();
        let missing = d.join("none.retrace");
        let first = run.decoded(&missing).err().expect("no such file");
        assert_eq!(run.decoded(&missing).err(), Some(first.clone()));
        assert_eq!(run.index(&missing).err(), Some(first), "an index of what cannot be decoded is that failure");
        assert!(run.connections(&missing).is_empty());
        assert_eq!(run.work(), (1, 0), "tried once, and never replayed");

        let no_snapshot = d.join("t.retrace");
        recording_with(&no_snapshot, vec![NetNote::Connect(ConnectVerdict::Outside { conn: conn(1, 2) })]);
        let first = run.index(&no_snapshot).expect_err("nothing to replay");
        assert_eq!(run.index(&no_snapshot).err(), Some(first));
        assert!(run.has_index(&no_snapshot), "held as the failure it was");
        assert_eq!(run.work(), (2, 1), "one decode and one try to replay, however often asked");
        assert!(!run.has_index(&missing.with_file_name("other.retrace")));
        let _ = std::fs::remove_dir_all(&d);
    }
}
