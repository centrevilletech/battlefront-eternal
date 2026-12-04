//! The waiting line of a per-tick budget. Work that does not fit a tick's allowance is never dropped: its request
//! waits here, one request per requester, and the allowance serves the line oldest first before anything new.
//! Deterministic: a plain vector in the order asked, no hashing; bounded by the requesters it was made for (the
//! live bots), reserved once, so a busy tick never allocates.

/// A request waiting in a [`Line`]: who asked, when it first asked (its place), its turn among the requests first
/// made at that same time, when it last asked, and what it asks.
#[derive(Clone, Debug, PartialEq)]
pub struct Waiting<K, T> {
    pub who: K,
    pub since: f64,
    pub turn: u32,
    pub asked: f64,
    pub what: T,
}

impl<K, T> Waiting<K, T> {
    /// Whether this request was made before `other` (first by time, then by its turn at that time).
    pub fn before(&self, other: &Self) -> bool {
        self.since < other.since || (self.since == other.since && self.turn < other.turn)
    }
}

/// A first come, first served line of requests, one per requester.
#[derive(Clone, Debug, PartialEq)]
pub struct Line<K, T> {
    items: Vec<Waiting<K, T>>,
    /// The time of the last request made, and the turns given at that time.
    turn_since: f64,
    turns: u32,
}

impl<K: Copy + PartialEq, T> Line<K, T> {
    /// A line for at most `requesters` requests (reserved now).
    pub fn with_capacity(requesters: usize) -> Self {
        Self { items: Vec::with_capacity(requesters), turn_since: f64::NEG_INFINITY, turns: 0 }
    }

    /// A new request by `who` at `now`, with its turn among the requests made at that time, not yet in the line
    /// (one served at once, which may come back with [`Line::put_back_in_order`]).
    pub fn request(&mut self, who: K, now: f64, what: T) -> Waiting<K, T> {
        if now != self.turn_since {
            self.turn_since = now;
            self.turns = 0;
        }
        let turn = self.turns;
        self.turns = self.turns.saturating_add(1);
        Waiting { who, since: now, turn, asked: now, what }
    }

    /// `who` asks at `now`. A requester already in the line keeps its place and its request is renewed; a new one
    /// joins at the back. False only when the line is full (more requesters than it was made for): the request is
    /// then not kept and its requester asks again.
    pub fn ask(&mut self, who: K, now: f64, what: T) -> bool {
        if let Some(item) = self.items.iter_mut().find(|item| item.who == who) {
            item.asked = now;
            item.what = what;
            return true;
        }
        if self.items.len() == self.items.capacity() {
            return false;
        }
        let item = self.request(who, now, what);
        self.items.push(item);
        true
    }

    /// `who` joins at place `at` (or the back), first asking at `now`: a request that took its turn and could not
    /// use it goes back ahead of the requests that have not had theirs.
    pub fn put_back(&mut self, at: usize, who: K, now: f64, what: T) -> bool {
        if let Some(i) = self.place(who) {
            self.items.remove(i);
        }
        if self.items.len() == self.items.capacity() {
            return false;
        }
        let at = at.min(self.items.len());
        let item = self.request(who, now, what);
        self.items.insert(at, item);
        true
    }

    /// A request that was served and could not use its turn goes back to the place its age gives it: after every
    /// request made before it, ahead of every one made after it.
    pub fn put_back_in_order(&mut self, item: Waiting<K, T>) -> bool {
        if let Some(i) = self.place(item.who) {
            self.items.remove(i);
        }
        if self.items.len() == self.items.capacity() {
            return false;
        }
        let at = self.items.iter().position(|other| item.before(other)).unwrap_or(self.items.len());
        self.items.insert(at, item);
        true
    }

    /// Where `who` stands (0 = first), if it waits.
    pub fn place(&self, who: K) -> Option<usize> {
        self.items.iter().position(|item| item.who == who)
    }

    /// `who` leaves the line (served, or no longer asking), with its request.
    pub fn take(&mut self, who: K) -> Option<Waiting<K, T>> {
        let i = self.place(who)?;
        Some(self.items.remove(i))
    }

    /// The oldest request leaves the line.
    pub fn take_first(&mut self) -> Option<Waiting<K, T>> {
        (!self.items.is_empty()).then(|| self.items.remove(0))
    }

    pub fn first(&self) -> Option<&Waiting<K, T>> {
        self.items.first()
    }

    pub fn get(&self, who: K) -> Option<&Waiting<K, T>> {
        self.items.iter().find(|item| item.who == who)
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// The most requests it holds.
    pub fn capacity(&self) -> usize {
        self.items.capacity()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &Waiting<K, T>> {
        self.items.iter()
    }

    /// Requests whose requester has not asked for longer than `stale` (it was served another way, gave up, or
    /// left) leave the line; the others keep their order.
    pub fn forget_unasked(&mut self, now: f64, stale: f64) {
        self.items.retain(|item| now - item.asked <= stale);
    }

    /// Every request leaves the line.
    pub fn clear(&mut self) {
        self.items.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::Line;

    #[test]
    fn a_line_serves_oldest_first_keeps_a_place_and_drops_nothing_it_can_hold() {
        let mut line: Line<u32, &str> = Line::with_capacity(3);
        assert!(line.ask(7, 1., "a") && line.ask(3, 2., "b") && line.ask(7, 3., "c"));
        assert_eq!((line.len(), line.place(7), line.get(7).unwrap().what, line.get(7).unwrap().since), (2, Some(0), "c", 1.));
        assert!(line.ask(9, 3., "d"));
        assert!(!line.ask(4, 3., "e"), "full: refused, not kept");
        assert_eq!(line.take_first().unwrap().who, 7);
        assert!(line.put_back(0, 5, 4., "f"));
        assert_eq!(line.iter().map(|w| w.who).collect::<Vec<_>>(), [5, 3, 9]);
        line.forget_unasked(6., 3.);
        assert_eq!(line.iter().map(|w| w.who).collect::<Vec<_>>(), [5, 9]);
        let capacity = line.items.capacity();
        for i in 0..100 {
            line.take_first();
            line.ask(i, 7., "g");
        }
        assert_eq!(line.items.capacity(), capacity, "never grows");
    }

    /// Seven requests at one time, each served and put back in the order served: the line keeps the order they were
    /// made in (before, each went back at one fixed place and the line came out reversed), and a request served
    /// later than an older one waiting goes back behind it.
    #[test]
    fn requests_put_back_keep_the_order_they_were_made_in() {
        let mut line: Line<u32, ()> = Line::with_capacity(8);
        let served: Vec<_> = (0..7).map(|who| line.request(who, 5., ())).collect();
        for item in served {
            assert!(line.put_back_in_order(item));
        }
        assert_eq!(line.iter().map(|w| w.who).collect::<Vec<_>>(), [0, 1, 2, 3, 4, 5, 6]);
        let first = line.take_first().unwrap();
        let fourth = line.take(4).unwrap();
        assert!(line.ask(9, 6., ()));
        assert!(line.put_back_in_order(fourth) && line.put_back_in_order(first));
        assert_eq!(line.iter().map(|w| w.who).collect::<Vec<_>>(), [0, 1, 2, 3, 4, 5, 6, 9]);
    }
}
