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
    language_name save_failed close_notice crypto_setup crypto_mismatch
    call_no_answer sound_failed not_connected replaced version_mismatch unexpected_reply invalid_address
    invalid_port address_not_found no_answer cannot_connect refusal_empty_name refusal_name_too_long
    refusal_name_invalid refusal_unexpected_message refusal_invalid_session refusal_unconfirmed_id
    refusal_no_new_people refusal_too_many_ids refusal_invite_not_found refusal_invalid_join
    refusal_key_timeout refusal_internal settings microphone output searching none_found system_default
    system_default_named test_sound dark_mode language your_name save name_changed
    name_changed_in_call server_address address_example connect cancel address_missing last_time now
    not_same_server server_changed_text do_not_connect trust_this_one getting_back dropped_now dropped_one
    dropped_many try_now where_do_you_meet type_the_address you no_output output_failed no_microphone
    microphone_failed turn_microphone_on turn_microphone_off press_m only_listening open_window back close
    maximize minimize mini_window app_stopped app_not_opened details_in windows_closed_app step_of name_title
    name_text continue_button choose_title have_invite have_invite_text want_group want_group_text join_title
    join_text join_again_text code_label join_button create_title create_text group_name_label
    group_name_example create_group connecting_wait options invite_friends voice_rooms new_room other_groups
    add_group empty_room enter you_are_here you_mark in_a_call talking_one talking_other first_room enter_call
    leave_call not_in_title not_in_text one_talking two_talking many_talking switch_note in_call_text
    solo_text mic_off_note no_mic_note mic_turn_off mic_turn_on mic_missing_banner mic_failed_banner
    choose_microphone offline_now offline_one offline_many mic_only_on_join call_bar_title call_bar_mic_on
    call_bar_mic_off go_to_call see_call bar_mic_off bar_mic_on nobody_yet rooms group_options open_now
    no_rooms_title no_rooms_owner no_rooms_member invite_title invite_text invite_message invite_message_server copy_invite copied
    later new_code_ready_title new_code_ready_text code_missing code_missing_owner make_code type_code
    members_one members_other member_left created_it change_code delete_group leave_group leave_group_hint
    remove remove_named remove_title remove_text remove_lost_text delete_title delete_group_text leave_title
    change_code_title change_code_text change_code_lost_text change_code_button delete_room delete_room_text
    delete_named new_room_text room_name_label room_name_example create_room other_group join_card_text
    create_card create_card_text join_dialog_title join_dialog_text create_dialog_text name_dialog_text
    sensitivity sensitivity_hint sensitivity_auto sensitivity_all sensitivity_manual test_microphone stop_test
    hearing_you say_something advanced other_server default_server connecting_title connecting_text
    trouble_title need_invite invite_incomplete invite_not_stored invite_saved invite_replaced
    refusal_no_new_servers refusal_too_many_servers refusal_server_limit refusal_group_limit
    refusal_owner_cannot_leave refusal_owner_only refusal_group_not_found refusal_group_full
    refusal_outdated_invite refusal_not_a_member refusal_owner_cannot_be_removed refusal_stale_key
    refusal_not_in_call refusal_not_sharing refusal_not_watching id_tooltip
    update_waiting update_restarting update_failed updated
    version auto_update check_updates update_to update_checking update_latest update_unreachable
    update_downloading update_available update_after_call update_after_server update_installing
    update_not_installed
    share_screen stop_showing show_title show_text screen_number main_screen show_screen showing_screen
    nobody_watching one_watching two_watching many_watching in_control sharing_mark someone_showing
    opens_if_wanted see_screen screen_of full_screen leave_full_screen opening_screen ask_control
    waiting_answer cancel_request control_title control_text control_warning allow not_now controlling
    release_control owner_active control_paused stop control_taken_back control_ended control_refused
    admin_window stopped_showing screen_failed screen_wayland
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
        Refusal::NotInCall => &t.refusal_not_in_call,
        Refusal::NotSharing => &t.refusal_not_sharing,
        Refusal::NotWatching => &t.refusal_not_watching,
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
