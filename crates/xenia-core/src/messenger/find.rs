//! Which existing conversation New Message would continue: the chat with one person, or a group
//! of exactly the people in its To line. Answered from what the device knows, never the server.

use std::collections::BTreeSet;

use super::Messenger;
use crate::{
    ids::{AccountId, ConversationRef},
    models::{ConversationSummary, Member},
    runtime::run,
};

/// Groups looked at, most recent first; the person is looking for one they use.
const GROUP_CANDIDATES: usize = 40;

#[uniffi::export]
impl Messenger {
    /// The conversation with exactly these people, if there is one: for one person their direct
    /// chat, for several a group whose members are me and them (invited ones count). `None`
    /// when there's none, or when the account isn't open.
    pub async fn find_conversation(&self, account_id: AccountId, user_ids: Vec<String>) -> Option<ConversationRef> {
        let engine = self.engine(&account_id).ok()?;
        let wanted: BTreeSet<String> = user_ids.into_iter().filter(|u| !u.is_empty()).collect();
        let conversations = engine.conversations();
        if let [one] = Vec::from_iter(&wanted).as_slice() {
            return direct_chat(&conversations, one).map(|id| ConversationRef::new(&account_id, id));
        }
        let candidates = group_candidates(&conversations, wanted.len());
        run(async move {
            for id in candidates {
                let Some(members) = engine.known_members(id.clone()).await else { continue };
                if same_people(&members, &wanted) {
                    return Some(ConversationRef::new(&account_id, id));
                }
            }
            None
        })
        .await
    }
}

/// The direct chat with `user`, the most recent if there are several.
fn direct_chat(conversations: &[ConversationSummary], user: &str) -> Option<String> {
    conversations
        .iter()
        .find(|c| c.is_dm && !c.is_invite && c.dm_user_id.as_deref() == Some(user))
        .map(|c| c.id.clone())
}

/// Groups that could hold me and `others` people: joined ones, not public, with no more joined
/// members than that (the rest may still be invited).
fn group_candidates(conversations: &[ConversationSummary], others: usize) -> Vec<String> {
    if others == 0 {
        return Vec::new();
    }
    conversations
        .iter()
        .filter(|c| !c.is_dm && !c.is_invite && !c.is_public && c.member_count <= others as u64 + 1)
        .take(GROUP_CANDIDATES)
        .map(|c| c.id.clone())
        .collect()
}

/// The members other than me are exactly `wanted`.
fn same_people(members: &[Member], wanted: &BTreeSet<String>) -> bool {
    let others: BTreeSet<&str> = members.iter().filter(|m| !m.is_you).map(|m| m.user_id.as_str()).collect();
    others.len() == wanted.len() && wanted.iter().all(|w| others.contains(w.as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rooms::rules::tests::room;

    fn dm(id: &str, user: &str) -> ConversationSummary {
        let mut r = room(id, user, true);
        r.is_dm = true;
        r.dm_user_id = Some(user.into());
        r
    }

    fn group(id: &str, joined: u64) -> ConversationSummary {
        let mut r = room(id, id, false);
        r.is_dm = false;
        r.member_count = joined;
        r
    }

    fn member(id: &str, me: bool) -> Member {
        Member { user_id: id.into(), name: id.into(), avatar_url: None, is_invited: false, is_admin: false, is_you: me }
    }

    fn set(ids: &[&str]) -> BTreeSet<String> {
        ids.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn a_direct_chat_is_found_by_the_other_person_and_not_from_an_invite() {
        let mut invited = dm("!invite", "@maya:x");
        invited.is_invite = true;
        let list = vec![invited, dm("!sam", "@sam:x"), dm("!maya", "@maya:x"), dm("!maya-old", "@maya:x")];
        assert_eq!(direct_chat(&list, "@maya:x").as_deref(), Some("!maya"));
        assert_eq!(direct_chat(&list, "@lee:x"), None);
    }

    #[test]
    fn groups_too_big_public_or_direct_are_never_candidates() {
        let mut public = group("!public", 3);
        public.is_public = true;
        let list = vec![group("!big", 9), public, dm("!dm", "@maya:x"), group("!fits", 3), group("!pending", 1)];
        assert_eq!(group_candidates(&list, 2), ["!fits", "!pending"]);
        assert!(group_candidates(&list, 0).is_empty());
    }

    #[test]
    fn a_group_matches_only_the_exact_people_besides_me() {
        let members = vec![member("@me:x", true), member("@maya:x", false), member("@sam:x", false)];
        assert!(same_people(&members, &set(&["@sam:x", "@maya:x"])));
        assert!(!same_people(&members, &set(&["@maya:x"])));
        assert!(!same_people(&members, &set(&["@maya:x", "@sam:x", "@lee:x"])));
        assert!(!same_people(&members, &set(&["@maya:x", "@lee:x"])));
    }
}
