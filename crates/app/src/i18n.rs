//! The texts of the interface. Each language is one file in `lang/`, with exactly the same keys.

use serde::Deserialize;
use std::sync::{
    LazyLock,
    atomic::{AtomicUsize, Ordering::Relaxed},
};
use vozerio_client_core::{Failure, JoinError, Language, Notice};
use vozerio_protocol::{MAX_GROUP_PARTICIPANTS, MAX_GROUPS_PER_SERVER, MAX_NAME_CHARS, MAX_SERVERS_PER_USER, Refusal};

macro_rules! texts {
    ($($field:ident)*) => {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        // Some are only shown on Windows.
        #[cfg_attr(not(windows), allow(dead_code))]
        pub struct Texts {
            $(pub $field: String,)*
        }
    };
}

texts! {
    language_name save_failed paste_code invite_saved close_notice people_zero people_one people_other
    need_invite crypto_setup crypto_mismatch call_no_answer sound_failed
    invite_incomplete not_connected invite_not_stored replaced version_mismatch
    unexpected_reply invalid_address invalid_port address_not_found no_answer cannot_connect
    refusal_empty_name refusal_name_too_long refusal_name_invalid refusal_unexpected_message
    refusal_invalid_session refusal_unconfirmed_id refusal_no_new_people refusal_too_many_ids
    refusal_no_new_servers refusal_too_many_servers refusal_server_limit refusal_group_limit
    refusal_invite_not_found refusal_owner_cannot_leave refusal_owner_only refusal_group_not_found
    refusal_group_full refusal_invalid_join refusal_outdated_invite refusal_key_timeout refusal_not_a_member
    refusal_owner_cannot_be_removed refusal_stale_key refusal_internal settings sensitivity sensitivity_hint microphone output
    searching none_found system_default system_default_named test_sound hear_myself stop_hearing dark_mode
    language change_name change_address you_are_at what_to_call_you your_name save name_changed name_changed_in_call id_copied
    id_tooltip copy_my_id start your_id click_to_copy where_do_you_meet type_the_address server_address
    address_example connect cancel address_missing last_time now not_same_server server_changed_text
    do_not_connect trust_this_one getting_back dropped_now dropped_one dropped_many voice_not_going try_now
    create_or_join new_server_name server_name_example create invite_code paste_here join new_group
    group_name_in group_name group_name_example delete_title leave_title remove_title delete_server_text
    leave_server_text delete_group_text remove_member_text delete_server leave_server delete_group
    remove_member keep_as_is you online offline copy_invite copied create_group invite_missing code_missing code_missing_owner
    enter_code new_code new_code_title new_code_text new_code_lost_text remove_member_lost_text
    invite_replaced remove_named remove just_you open_named server_tooltip no_output output_failed
    leave no_microphone microphone_failed microphone_off microphone_on only_listening press_m
    turn_microphone_on turn_microphone_off pick_a_group invite_action invite_to back_to join_group delete
    delete_named empty open_window back forward close maximize minimize mini_window app_stopped
    app_not_opened details_in windows_closed_app
}

/// The catalog of each language, in the order of `Language::ALL`.
const CATALOGS: [&str; Language::ALL.len()] = [include_str!("../lang/en.json"), include_str!("../lang/pt-BR.json")];

static TEXTS: LazyLock<Vec<Texts>> = LazyLock::new(|| {
    // The catalogs are part of the program, and the tests read every one of them.
    CATALOGS.iter().map(|json| serde_json::from_str(json).expect("valid language file")).collect()
});

/// Position in `Language::ALL` of the language on screen.
static CURRENT: AtomicUsize = AtomicUsize::new(0);

pub fn set(language: Language) {
    CURRENT.store(Language::ALL.iter().position(|l| *l == language).unwrap_or_default(), Relaxed);
}

/// The texts in the language on screen.
pub fn t() -> &'static Texts {
    &TEXTS[CURRENT.load(Relaxed)]
}

pub fn of(language: Language) -> &'static Texts {
    let at = Language::ALL.iter().position(|l| *l == language).unwrap_or_default();
    &TEXTS[at]
}

/// Fills the `{name}` marks of a text, in one pass: what is put in is never read again, so a name
/// with braces stays as it is.
pub fn fill(text: &str, values: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('{') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let found = after.find('}').and_then(|end| {
            let (_, value) = values.iter().find(|(name, _)| *name == &after[..end])?;
            Some((value, end))
        });
        match found {
            Some((value, end)) => {
                out.push_str(value);
                rest = &after[end + 1..];
            }
            None => {
                out.push('{');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

pub fn count_people(n: usize) -> String {
    match n {
        0 => t().people_zero.clone(),
        1 => t().people_one.clone(),
        n => fill(&t().people_other, &[("count", &n.to_string())]),
    }
}

pub fn refusal(reason: Refusal) -> String {
    let t = t();
    let limited = |text: &str, max: usize| fill(text, &[("max", &max.to_string())]);
    let text = match reason {
        Refusal::EmptyName => &t.refusal_empty_name,
        Refusal::NameTooLong => return limited(&t.refusal_name_too_long, MAX_NAME_CHARS),
        Refusal::NameInvalidCharacters => &t.refusal_name_invalid,
        Refusal::UnexpectedMessage => &t.refusal_unexpected_message,
        Refusal::InvalidSession => &t.refusal_invalid_session,
        Refusal::UnconfirmedId => &t.refusal_unconfirmed_id,
        Refusal::NoNewPeople => &t.refusal_no_new_people,
        Refusal::TooManyNewIds => &t.refusal_too_many_ids,
        Refusal::NoNewServers => &t.refusal_no_new_servers,
        Refusal::TooManyNewServers => &t.refusal_too_many_servers,
        Refusal::ServerLimit => return limited(&t.refusal_server_limit, MAX_SERVERS_PER_USER),
        Refusal::GroupLimit => return limited(&t.refusal_group_limit, MAX_GROUPS_PER_SERVER),
        Refusal::InviteNotFound => &t.refusal_invite_not_found,
        Refusal::OwnerCannotLeave => &t.refusal_owner_cannot_leave,
        Refusal::OwnerOnly => &t.refusal_owner_only,
        Refusal::GroupNotFound => &t.refusal_group_not_found,
        Refusal::GroupFull => return limited(&t.refusal_group_full, MAX_GROUP_PARTICIPANTS),
        Refusal::InvalidJoinRequest => &t.refusal_invalid_join,
        Refusal::OutdatedInvite => &t.refusal_outdated_invite,
        Refusal::KeyExchangeTimeout => &t.refusal_key_timeout,
        Refusal::NotAMember => &t.refusal_not_a_member,
        Refusal::OwnerCannotBeRemoved => &t.refusal_owner_cannot_be_removed,
        Refusal::StaleKey => &t.refusal_stale_key,
        Refusal::Internal => &t.refusal_internal,
    };
    text.clone()
}

pub fn notice(notice: &Notice) -> String {
    let t = t();
    let text = match notice {
        Notice::Refused(reason) => return refusal(*reason),
        Notice::NeedInvite => &t.need_invite,
        Notice::CannotStore => &t.invite_not_stored,
        Notice::CryptoSetup => &t.crypto_setup,
        Notice::CryptoMismatch => &t.crypto_mismatch,
        Notice::CallNoAnswer => &t.call_no_answer,
        Notice::Sound(error) => return fill(&t.sound_failed, &[("error", error)]),
    };
    text.clone()
}

pub fn join_error(error: JoinError) -> String {
    let t = t();
    match error {
        JoinError::Incomplete => &t.invite_incomplete,
        JoinError::NotConnected => &t.not_connected,
    }
    .clone()
}

pub fn failure(failure: &Failure) -> String {
    let t = t();
    let text = match failure {
        Failure::Replaced => &t.replaced,
        Failure::Refused(reason) => return refusal(*reason),
        Failure::VersionMismatch => &t.version_mismatch,
        Failure::UnexpectedReply => &t.unexpected_reply,
        Failure::InvalidAddress => &t.invalid_address,
        Failure::InvalidPort(port) => return fill(&t.invalid_port, &[("port", port)]),
        Failure::AddressNotFound(host) => return fill(&t.address_not_found, &[("host", host)]),
        Failure::NoAnswer => &t.no_answer,
        Failure::CannotConnect => &t.cannot_connect,
    };
    text.clone()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    /// The `{name}` marks of a text, in order of name.
    fn marks(text: &str) -> Vec<&str> {
        let mut marks: Vec<&str> = text.split('{').skip(1).map(|part| part.split_once('}').expect(text).0).collect();
        assert_eq!(text.matches('}').count(), marks.len(), "{text}");
        marks.sort();
        marks
    }

    #[test]
    fn every_language_has_the_same_texts_and_marks() {
        let read = |json| serde_json::from_str::<BTreeMap<String, String>>(json).unwrap();
        let english = read(CATALOGS[0]);
        for language in Language::ALL {
            assert!(!of(language).language_name.is_empty());
        }
        for json in CATALOGS {
            let other = read(json);
            assert_eq!(other.keys().collect::<Vec<_>>(), english.keys().collect::<Vec<_>>());
            for (key, text) in &other {
                assert!(!text.trim().is_empty(), "{key}");
                assert_eq!(marks(text), marks(&english[key]), "{key}");
            }
        }
    }

    #[test]
    fn marks_are_filled_once() {
        assert_eq!(fill("{a} and {b}", &[("a", "{b}"), ("b", "two")]), "{b} and two");
        assert_eq!(fill("{other} {", &[("a", "1")]), "{other} {");
    }
}
