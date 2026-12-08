//! What New Message holds while it is open: who it is to, from which account, the group's name
//! and the first message. Plain data with the rules of the SwiftUI app's `NewMessageModel`, so
//! it is tested without a screen. Inputs survive a failed send, so trying again is one press.

use xenia_core::{AccountId, AccountInfo, ConversationRef, ConversationSummary, Network, Person};
use xenia_core::{normalize_for_search, parse_address};

use super::copy;

/// How many suggestions show under the To line.
pub const SUGGESTION_LIMIT: usize = 30;
/// Typed words shorter than this don't search the directory.
pub const SEARCH_MIN_CHARS: usize = 2;

/// Someone in the To line or among the suggestions, in the account that would message them.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Recipient {
    pub account: AccountId,
    pub address: String,
    /// Their name, or the address when none is known.
    pub name: String,
    pub avatar_url: Option<String>,
}

impl Recipient {
    pub fn new(account: AccountId, address: String, name: Option<&str>, avatar_url: Option<String>) -> Self {
        let name = name.map(str::trim).filter(|n| !n.is_empty()).map_or_else(|| address.clone(), str::to_owned);
        Self { account, address, name, avatar_url }
    }

    pub fn of_person(person: &Person, account: &AccountId) -> Self {
        Self::new(account.clone(), person.user_id.clone(), person.display_name.as_deref(), person.avatar_url.clone())
    }

    /// The same person in the same account.
    pub fn same(&self, other: &Recipient) -> bool {
        self.account == other.account && self.address == other.address
    }

    /// The id rows and tokens are keyed by.
    pub fn key(&self) -> String {
        format!("{}\n{}", self.account, self.address)
    }

    fn matches(&self, term: &str) -> bool {
        normalize_for_search(&self.name).contains(term) || normalize_for_search(&self.address).contains(term)
    }
}

/// What New Message sends to, from the people in its To line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Nobody,
    /// One person: their chat, opened or started.
    Direct(String),
    /// Several people, or one when it was opened as New Group.
    Group(Vec<String>),
}

impl Target {
    pub fn new(addresses: Vec<String>, as_group: bool) -> Self {
        match addresses.len() {
            0 => Target::Nobody,
            1 if !as_group => Target::Direct(addresses.into_iter().next().unwrap_or_default()),
            _ => Target::Group(addresses),
        }
    }

    pub fn is_group(&self) -> bool {
        matches!(self, Target::Group(_))
    }

    pub fn people(&self) -> Vec<String> {
        match self {
            Target::Nobody => Vec::new(),
            Target::Direct(one) => vec![one.clone()],
            Target::Group(all) => all.clone(),
        }
    }
}

/// What the lookup for an existing conversation asks: the people, by the account they are in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lookup {
    pub account: AccountId,
    pub people: Vec<String>,
}

/// What a directory search asks: the words, in the From account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Search {
    pub account: AccountId,
    pub term: String,
}

/// What a send asks the core to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Start {
    /// The conversation is there already (found, or made by a send that failed after): only the
    /// message goes, if there is one.
    Into { conversation: ConversationRef, message: Option<String> },
    /// One person's chat or a new group, then the message.
    New { account: AccountId, people: Vec<String>, name: Option<String>, message: Option<String>, target: Target },
}

/// A complete address as `network` writes it, tidied, or `None` while it isn't one yet.
pub fn address(text: &str, network: Network) -> Option<String> {
    parse_address(network, text.to_owned())
}

/// Commas, semicolons and new lines end an address, as in Mail's To line: what came before them,
/// and the rest still being typed.
pub fn split(text: &str) -> (Vec<String>, String) {
    let separator = |c: char| matches!(c, ',' | ';' | '\n');
    if !text.contains(separator) {
        return (Vec::new(), text.to_owned());
    }
    let mut parts: Vec<&str> = text.split(separator).collect();
    let rest = parts.pop().unwrap_or_default().trim_start_matches(' ').to_owned();
    let finished = parts.into_iter().map(str::trim).filter(|p| !p.is_empty()).map(str::to_owned).collect();
    (finished, rest)
}

/// People already chatted with whose name or address matches, the From account's first, then the
/// directory's. With someone in the To line, only their account's, since one conversation can't
/// span two. With nothing typed, the most recent ones (the + button's list).
pub fn rank(
    query: &str,
    known: &[Recipient],
    directory: &[Recipient],
    chosen: &[Recipient],
    from: Option<&AccountId>,
    limit: usize,
) -> Vec<Recipient> {
    let term = normalize_for_search(query.trim());
    let locked = chosen.first().map(|r| &r.account);
    let matching: Vec<&Recipient> = known.iter().filter(|r| term.is_empty() || r.matches(&term)).collect();
    let mine = matching.iter().copied().filter(|r| Some(&r.account) == from);
    let others = matching.iter().copied().filter(|r| Some(&r.account) != from);
    let found = directory.iter().filter(|r| Some(&r.account) == from);
    let mut out: Vec<Recipient> = Vec::new();
    for person in mine.chain(others).chain(found) {
        if out.len() >= limit {
            break;
        }
        let other_account = locked.is_some_and(|a| *a != person.account);
        let taken = chosen.iter().any(|c| c.same(person));
        if !other_account && !taken && !out.iter().any(|o| o.same(person)) {
            out.push(person.clone());
        }
    }
    out
}

/// The accounts that can start something: chats for New Message, groups for New Group.
pub fn eligible(accounts: &[AccountInfo], as_group: bool) -> Vec<AccountInfo> {
    accounts
        .iter()
        .filter(|a| a.state == xenia_core::AccountState::SignedIn)
        .filter(|a| if as_group { a.capabilities.groups } else { a.capabilities.direct_chats || a.capabilities.groups })
        .cloned()
        .collect()
}

/// People from the chats already on this device, in the order given (most recent first).
pub fn known_people(conversations: &[ConversationSummary], accounts: &[AccountInfo]) -> Vec<Recipient> {
    conversations
        .iter()
        .filter(|c| accounts.iter().any(|a| a.id == c.account_id) && c.is_dm && !c.is_invite)
        .filter_map(|c| {
            let user = c.dm_user_id.clone()?;
            Some(Recipient::new(c.account_id.clone(), user, Some(&c.name), c.avatar_url.clone()))
        })
        .collect()
}

/// New Message's state.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Compose {
    pub accounts: Vec<AccountInfo>,
    /// Opened as New Group: one person still makes a group, and its name shows from the start.
    pub starts_as_group: bool,
    pub from: Option<AccountId>,
    pub recipients: Vec<Recipient>,
    /// What's typed in the To line. Change it with [`Compose::set_query`].
    pub query: String,
    pub group_name: String,
    pub text: String,
    pub known: Vec<Recipient>,
    /// The From account's directory, for the words in `searched`.
    pub directory: Vec<Recipient>,
    pub searching: bool,
    /// The + button's list: recent people while nothing is typed.
    pub browsing: bool,
    /// The suggestion Return takes, moved with the arrow keys.
    pub highlighted: usize,
    /// The token Backspace selected, before a second Backspace removes it.
    pub selected_token: Option<String>,
    pub sending: bool,
    pub error: Option<String>,
    /// Counts failed sends, so the error line can move each time one fails.
    pub failures: u32,
    /// The conversation with exactly the people in the To line, when there is one.
    pub existing: Option<ConversationRef>,
    /// Made by a send that failed after it: trying again only sends.
    created: Option<(Target, ConversationRef)>,
}

impl Compose {
    pub fn new(accounts: Vec<AccountInfo>, from: Option<&AccountId>, starts_as_group: bool) -> Self {
        let from_id = accounts.iter().find(|a| Some(&a.id) == from).or(accounts.first()).map(|a| a.id.clone());
        Self { accounts, starts_as_group, from: from_id, ..Self::default() }
    }

    // MARK: Derived

    pub fn from_account(&self) -> Option<&AccountInfo> {
        self.accounts.iter().find(|a| Some(&a.id) == self.from.as_ref())
    }

    pub fn network(&self) -> Network {
        self.from_account().map_or(Network::Matrix, |a| a.network)
    }

    /// The From line shows with more than one account to choose from.
    pub fn shows_from(&self) -> bool {
        self.accounts.len() > 1
    }

    pub fn target(&self) -> Target {
        Target::new(self.recipients.iter().map(|r| r.address.clone()).collect(), self.starts_as_group)
    }

    /// The From account can make a group: its network can, and its server hosts them.
    pub fn can_make_groups(&self) -> bool {
        self.from_account().is_some_and(|a| a.capabilities.groups && a.capabilities.group_service_available)
    }

    /// Only for a new group the server can make; an existing one keeps its own name.
    pub fn shows_group_name(&self) -> bool {
        (self.starts_as_group || self.recipients.len() > 1) && self.can_make_groups() && self.existing.is_none()
    }

    /// A full address typed in, and the account it would go from.
    pub fn typed(&self) -> Option<Recipient> {
        let locked = self.recipients.first().map(|r| &r.account);
        let order = self
            .from_account()
            .into_iter()
            .chain(self.accounts.iter().filter(|a| Some(&a.id) != self.from.as_ref()))
            .filter(|a| locked.is_none_or(|l| *l == a.id));
        for account in order {
            if let Some(found) = address(&self.query, account.network) {
                return Some(Recipient::new(account.id.clone(), found, None, None));
            }
        }
        None
    }

    pub fn suggestions(&self) -> Vec<Recipient> {
        if self.query.trim().is_empty() && !self.browsing {
            return Vec::new();
        }
        let mut ranked =
            rank(&self.query, &self.known, &self.directory, &self.recipients, self.from.as_ref(), SUGGESTION_LIMIT);
        if let Some(typed) = self.typed()
            && !ranked.iter().any(|r| r.same(&typed))
            && !self.recipients.iter().any(|r| r.same(&typed))
        {
            // People it matches come first, so Return takes the person and not the fragment.
            ranked.push(typed);
        }
        ranked
    }

    /// One plain sentence under the To line, when something stands in the way.
    pub fn note(&self) -> Option<String> {
        if self.target().is_group() && !self.can_make_groups() && self.existing.is_none() {
            return Some(copy::NO_GROUP_SERVICE.to_owned());
        }
        let term = self.query.trim();
        if term.chars().count() < SEARCH_MIN_CHARS || self.searching || !self.suggestions().is_empty() {
            return None;
        }
        let needle = normalize_for_search(term);
        if self.recipients.iter().any(|r| r.matches(&needle)) {
            return None;
        }
        if let Some(locked) = self.recipients.first().map(|r| &r.account)
            && self.accounts.iter().any(|a| a.id != *locked && address(term, a.network).is_some())
            && let Some(account) = self.accounts.iter().find(|a| a.id == *locked)
        {
            return Some(copy::same_account(&account.title));
        }
        Some(copy::full_address(self.network()).to_owned())
    }

    pub fn has_text(&self) -> bool {
        !self.text.trim().is_empty()
    }

    /// Send (or Create) can go: the message is never required, so Send with one person and no
    /// message opens their chat.
    pub fn can_send(&self) -> bool {
        if self.sending || self.from.is_none() {
            return false;
        }
        match self.target() {
            Target::Nobody => self.typed().is_some(),
            Target::Direct(_) => true,
            Target::Group(_) => self.can_make_groups() || self.existing.is_some(),
        }
    }

    /// The word that starts it in place of the Send arrow: Create, for a group that doesn't
    /// exist yet while nothing is written. Everything else starts from the arrow.
    pub fn start_title(&self) -> Option<&'static str> {
        match self.target() {
            Target::Group(_) if self.existing.is_none() && !self.has_text() => Some(copy::CREATE),
            _ => None,
        }
    }

    /// What to look up an existing conversation for: nothing with nobody yet, or one person in
    /// a sheet opened as New Group.
    pub fn lookup(&self) -> Option<Lookup> {
        let account = self.from.clone()?;
        match self.target() {
            Target::Nobody => None,
            Target::Direct(one) => Some(Lookup { account, people: vec![one] }),
            Target::Group(all) if all.len() > 1 => Some(Lookup { account, people: all }),
            Target::Group(_) => None,
        }
    }

    /// The answer for `asked`, if it is still the question.
    pub fn found(&mut self, conversation: Option<ConversationRef>, asked: &Lookup) {
        if self.lookup().as_ref() == Some(asked) {
            self.existing = conversation;
        }
    }

    /// What the directory is searched for now, if anything: two or more characters, an account
    /// that can, and not a full address.
    pub fn search(&self) -> Option<Search> {
        let term = self.query.trim();
        let from = self.from_account()?;
        let searchable =
            term.chars().count() >= SEARCH_MIN_CHARS && from.capabilities.people_search && self.typed().is_none();
        searchable.then(|| Search { account: from.id.clone(), term: term.to_owned() })
    }

    /// The directory's answer for `asked`. Dropped unless it is still the question: an answer
    /// to older words never shows over newer ones.
    pub fn searched(&mut self, asked: &Search, people: Vec<Person>) -> bool {
        if self.search().as_ref() != Some(asked) {
            return false;
        }
        let own = self.from_account().and_then(|a| a.address.clone());
        self.directory = people
            .iter()
            .filter(|p| Some(&p.user_id) != own.as_ref())
            .map(|p| Recipient::of_person(p, &asked.account))
            .collect();
        self.searching = false;
        true
    }

    /// People added by their address alone, whose names the server may know.
    pub fn unnamed(&self) -> Vec<Recipient> {
        self.recipients.iter().filter(|r| r.name == r.address).cloned().collect()
    }

    /// A name found for someone already in the To line.
    pub fn named(&mut self, person: &Recipient, found: &Person) {
        if let Some(r) = self.recipients.iter_mut().find(|r| r.same(person)) {
            let renamed = Recipient::of_person(found, &person.account);
            if renamed.name != r.name {
                *r = renamed;
            }
        }
    }

    // MARK: Editing

    pub fn set_from(&mut self, id: &AccountId) {
        if self.from.as_ref() == Some(id) || !self.accounts.iter().any(|a| a.id == *id) {
            return;
        }
        self.from = Some(id.clone());
        self.recipients.retain(|r| r.account == *id);
        self.directory.clear();
        self.created = None;
        self.existing = None;
    }

    pub fn add(&mut self, person: Recipient) {
        if self.recipients.iter().any(|r| r.same(&person)) {
            return;
        }
        if self.recipients.is_empty() && self.from.as_ref() != Some(&person.account) {
            self.set_from(&person.account);
        }
        if self.from.as_ref() != Some(&person.account) {
            return;
        }
        self.recipients.push(person);
        self.query.clear();
        self.browsing = false;
        self.highlighted = 0;
        self.selected_token = None;
        self.created = None;
        self.existing = None;
    }

    pub fn remove(&mut self, person: &Recipient) {
        self.recipients.retain(|r| !r.same(person));
        if self.selected_token.as_deref() == Some(person.key().as_str()) {
            self.selected_token = None;
        }
        self.created = None;
        self.existing = None;
    }

    /// Return or a comma: the highlighted suggestion, else a typed address. False when nothing
    /// typed could be anyone.
    pub fn commit(&mut self) -> bool {
        let shown = self.suggestions();
        if let Some(person) = shown.get(self.highlighted) {
            self.add(person.clone());
            return true;
        }
        if let Some(typed) = self.typed() {
            self.add(typed);
            return true;
        }
        false
    }

    /// Backspace in the empty To field: selects the last token, then removes it, as in Mail.
    pub fn backspace(&mut self) -> bool {
        if !self.query.is_empty() {
            return false;
        }
        let Some(last) = self.recipients.last().cloned() else { return false };
        if self.selected_token.as_deref() == Some(last.key().as_str()) {
            self.remove(&last);
        } else {
            self.selected_token = Some(last.key());
        }
        true
    }

    pub fn move_highlight(&mut self, step: isize) -> bool {
        let count = self.suggestions().len();
        if count == 0 {
            return false;
        }
        self.highlighted = self.highlighted.saturating_add_signed(step).min(count - 1);
        true
    }

    /// The To field changed: a comma or semicolon turns what's before it into tokens, and what
    /// couldn't become anyone stays to be fixed.
    pub fn set_query(&mut self, text: &str) {
        self.query = text.to_owned();
        self.highlighted = 0;
        if !self.query.is_empty() {
            self.selected_token = None;
        }
        if self.search().is_none() {
            self.directory.clear();
            self.searching = false;
        }
        let (finished, rest) = split(text);
        if finished.is_empty() {
            return;
        }
        let mut unmatched = Vec::new();
        for part in finished {
            self.query = part.clone();
            self.highlighted = 0;
            if !self.commit() {
                unmatched.push(part);
            }
        }
        unmatched.push(rest);
        self.query = unmatched.into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(", ");
    }

    // MARK: Sending

    /// Starts a send: what to ask the core, or `None` when nothing can go yet. A typed address
    /// with nobody in the To line becomes its token first.
    pub fn begin_send(&mut self) -> Option<Start> {
        if self.recipients.is_empty()
            && let Some(typed) = self.typed()
        {
            self.add(typed);
        }
        if !self.can_send() {
            return None;
        }
        let account = self.from.clone()?;
        let target = self.target();
        if target == Target::Nobody {
            return None;
        }
        let message = Some(self.text.trim().to_owned()).filter(|t| !t.is_empty());
        let made = self
            .existing
            .clone()
            .or_else(|| self.created.as_ref().filter(|(made_for, _)| *made_for == target).map(|(_, c)| c.clone()));
        self.sending = true;
        self.error = None;
        Some(match made {
            Some(conversation) => Start::Into { conversation, message },
            None => {
                // A name, even an empty one, makes a group of one person too (New Group).
                let name = target.is_group().then(|| self.group_name.trim().to_owned());
                Start::New { account, people: target.people(), name, message, target }
            }
        })
    }

    /// The conversation was made, though what came after may still fail: a retry only sends.
    pub fn made(&mut self, target: Target, conversation: ConversationRef) {
        self.created = Some((target, conversation));
    }

    pub fn failed(&mut self, error: String) {
        self.error = Some(error);
        self.failures += 1;
        self.sending = false;
    }

    /// Accounts signed in or out while it is open.
    pub fn update_accounts(&mut self, accounts: Vec<AccountInfo>) {
        let ids = |list: &[AccountInfo]| list.iter().map(|a| a.id.clone()).collect::<Vec<_>>();
        if ids(&accounts) == ids(&self.accounts) {
            return;
        }
        self.accounts = accounts;
        if !self.accounts.iter().any(|a| Some(&a.id) == self.from.as_ref()) {
            self.from = self.accounts.first().map(|a| a.id.clone());
            let from = self.from.clone();
            self.recipients.retain(|r| Some(&r.account) == from.as_ref());
            self.existing = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use xenia_core::{AccountCapabilities, AccountState, ConnectionState};

    pub(crate) fn account_id(n: u8) -> AccountId {
        use serde::{Deserialize, de::IntoDeserializer, de::value::Error};
        let raw = format!("6f9619ff-8b86-d011-b42d-00c04fc964f{n:x}");
        let id: serde::de::value::StringDeserializer<Error> = raw.into_deserializer();
        AccountId::deserialize(id).unwrap_or_else(|_| unreachable!("a string is an account id"))
    }

    fn account(n: u8, network: Network) -> AccountInfo {
        let capabilities = AccountCapabilities {
            direct_chats: true,
            groups: true,
            people_search: network == Network::Matrix,
            group_service_available: true,
            ..AccountCapabilities::default()
        };
        AccountInfo {
            id: account_id(n),
            network,
            name: String::new(),
            title: format!("Account {n}"),
            color: 0,
            symbol: String::new(),
            category_id: None,
            address: Some(if network == Network::Matrix {
                "@luke:example.org".into()
            } else {
                "luke@example.org".into()
            }),
            server: None,
            display_name: None,
            avatar_url: None,
            device_id: None,
            state: AccountState::SignedIn,
            connection: ConnectionState::Connected,
            capabilities,
        }
    }

    fn compose() -> Compose {
        let mut c = Compose::new(vec![account(1, Network::Matrix), account(2, Network::Xmpp)], None, false);
        c.known = vec![
            Recipient::new(account_id(1), "@maya:example.org".into(), Some("Maya Chen"), None),
            Recipient::new(account_id(1), "@sam:example.org".into(), Some("Sam Ortiz"), None),
            Recipient::new(account_id(2), "jordan@example.org".into(), Some("Jordan"), None),
        ];
        c
    }

    #[test]
    fn a_comma_turns_a_full_address_into_a_token() {
        let mut c = compose();
        c.set_query("@zoe:example.org, ");
        assert_eq!(c.recipients.len(), 1);
        assert_eq!(c.recipients[0].address, "@zoe:example.org");
        assert_eq!(c.query, "");
    }

    #[test]
    fn what_isnt_anyone_stays_to_be_fixed() {
        let mut c = compose();
        c.set_query("zzz, @ok:example.org; mor");
        assert_eq!(c.recipients.len(), 1);
        assert_eq!(c.query, "zzz, mor");
    }

    #[test]
    fn addresses_are_tidied_by_the_core() {
        assert_eq!(address("maya:matrix.org", Network::Matrix).as_deref(), Some("@maya:matrix.org"));
        assert_eq!(address("Maya@Example.org/phone", Network::Xmpp).as_deref(), Some("maya@example.org"));
        assert_eq!(address("maya", Network::Matrix), None);
        assert_eq!(address("maya@", Network::Xmpp), None);
    }

    #[test]
    fn return_takes_the_highlighted_suggestion() {
        let mut c = compose();
        c.set_query("sa");
        assert!(c.move_highlight(1) || c.suggestions().len() == 1);
        assert!(c.commit());
        assert_eq!(c.recipients[0].name, "Sam Ortiz");
    }

    #[test]
    fn backspace_selects_the_last_token_then_removes_it() {
        let mut c = compose();
        c.set_query("@zoe:example.org,");
        assert!(c.backspace());
        assert_eq!(c.recipients.len(), 1);
        assert!(c.selected_token.is_some());
        assert!(c.backspace());
        assert!(c.recipients.is_empty());
        assert!(!c.backspace());
    }

    #[test]
    fn two_people_make_a_group_with_a_name() {
        let mut c = compose();
        c.set_query("maya,");
        assert_eq!(c.target(), Target::Direct("@maya:example.org".into()));
        assert!(!c.shows_group_name());
        assert_eq!(c.start_title(), None);
        assert!(c.can_send());
        c.set_query("sam,");
        assert!(c.target().is_group());
        assert!(c.shows_group_name());
        assert_eq!(c.start_title(), Some(copy::CREATE));
        c.text = "Hello".into();
        assert_eq!(c.start_title(), None);
    }

    #[test]
    fn an_existing_group_keeps_its_name() {
        let mut c = compose();
        c.set_query("maya, sam,");
        let asked = c.lookup().unwrap_or_else(|| unreachable!());
        c.found(Some(ConversationRef { account_id: account_id(1), id: "!g:example.org".into() }), &asked);
        assert!(!c.shows_group_name());
        assert_eq!(c.start_title(), None);
        assert!(c.can_send());
    }

    #[test]
    fn the_to_line_keeps_to_one_account() {
        let mut c = compose();
        c.set_query("maya,");
        c.set_query("jordan");
        assert!(c.suggestions().iter().all(|r| r.account == account_id(1)));
        c.set_query("bo@example.org");
        assert_eq!(c.note(), Some(copy::same_account("Account 1")));
    }

    #[test]
    fn a_stale_directory_answer_is_dropped() {
        let mut c = compose();
        c.set_query("ma");
        let old = c.search().unwrap_or_else(|| unreachable!());
        c.set_query("mal");
        let person = Person { user_id: "@mallory:example.org".into(), display_name: None, avatar_url: None };
        assert!(!c.searched(&old, vec![person.clone()]));
        assert!(c.directory.is_empty());
        let now = c.search().unwrap_or_else(|| unreachable!());
        assert!(c.searched(&now, vec![person]));
        assert_eq!(c.directory.len(), 1);
    }

    #[test]
    fn a_full_address_isnt_searched_for() {
        let mut c = compose();
        c.set_query("@maya:example.org");
        assert!(c.search().is_none());
    }

    #[test]
    fn a_retry_after_the_group_was_made_only_sends() {
        let mut c = compose();
        c.set_query("maya, sam,");
        c.text = "Hi".into();
        let Some(Start::New { target, .. }) = c.begin_send() else { unreachable!() };
        let made = ConversationRef { account_id: account_id(1), id: "!new:example.org".into() };
        c.made(target, made.clone());
        c.failed("The message didn't send.".into());
        assert_eq!(c.text, "Hi", "inputs survive a failed send");
        assert_eq!(c.begin_send(), Some(Start::Into { conversation: made, message: Some("Hi".into()) }));
    }

    #[test]
    fn choosing_a_person_from_another_account_moves_from_with_them() {
        let mut c = compose();
        c.set_query("jor");
        assert!(c.commit());
        assert_eq!(c.from, Some(account_id(2)));
    }
}
