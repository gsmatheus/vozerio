//! Create or join, a new group, and the questions before deleting or removing.

use super::{column, title_top};
use crate::{
    i18n::{self, fill, t},
    theme::*,
    ui::{App, Confirm, Layout, Screen},
    widgets::*,
};
use eframe::egui::{Align, CornerRadius, Rect, Ui, pos2, vec2};
use vozerio_client_core::View;
use vozerio_protocol::{ClientMsg, MAX_NAME_CHARS, ServerId, clean_name};

/// A big field with the button inside.
pub(super) struct Big<'a> {
    pub id: &'a str,
    pub label: &'a str,
    pub hint: &'a str,
    pub limit: usize,
    pub focus: bool,
    pub action: &'a str,
    pub kind: Kind,
}

/// Returns `true` on Enter or on a click of the button.
pub(super) fn big_field(ui: &mut Ui, rect: Rect, value: &mut String, big: &Big) -> bool {
    let p = pal(ui.ctx());
    ui.painter().rect_filled(rect, CornerRadius::same(18), p.ground);
    let width = button_width(ui, big.action);
    let button = Rect::from_min_size(pos2(rect.right() - 8.0 - width, rect.top() + 8.0), vec2(width, BUTTON));
    let text = Rect::from_min_max(
        pos2(rect.left() + 20.0, rect.top() + 16.0),
        pos2(button.left() - 12.0, rect.top() + 16.0 + HEAD.line_height()),
    );
    let spec = FieldSpec {
        id: big.id,
        label: big.label,
        hint: big.hint,
        limit: big.limit,
        focus: big.focus,
        align: Align::Min,
    };
    let entered = edit(ui, text, value, HEAD, &spec);
    button_in(ui, button, big.action, big.kind).clicked() || entered
}

impl App {
    pub fn create_or_join(&mut self, ui: &mut Ui, layout: Layout, view: &View) {
        let p = pal(ui.ctx());
        let col = column(layout);
        let top = title_top(layout);
        let (x, width) = (col.left(), col.width());
        TITLE.paint(ui, pos2(x, top), &t().create_or_join, p.ink, width);

        SMALL.paint(ui, pos2(x, top + 66.0), &t().new_server_name, p.soft, width);
        let field = Rect::from_min_size(pos2(x, top + 96.0), vec2(width, 60.0));
        let create = Big {
            id: "server name",
            label: &t().new_server_name,
            hint: &t().server_name_example,
            limit: MAX_NAME_CHARS,
            focus: self.opened,
            action: &t().create,
            kind: Kind::Full,
        };
        if big_field(ui, field, &mut self.server_name, &create) {
            self.create_server(view);
        }

        SMALL.paint(ui, pos2(x, top + 184.0), &t().invite_code, p.soft, width);
        let field = Rect::from_min_size(pos2(x, top + 214.0), vec2(width, 60.0));
        let join = Big {
            id: "invite",
            label: &t().invite_code,
            hint: &t().paste_here,
            // 12 characters, with room for dashes and stray spaces.
            limit: 20,
            focus: false,
            action: &t().join,
            kind: Kind::Paper,
        };
        let before = self.invite.clone();
        let entered = big_field(ui, field, &mut self.invite, &join);
        self.invite = self.invite.to_uppercase();
        if self.invite != before.to_uppercase() {
            self.invite_error = None;
        }
        if entered {
            self.join_server(view);
        }
        if let Some(error) = &self.invite_error {
            SMALL.paint(ui, pos2(x + 2.0, top + 282.0), error, VOICES[1], width);
        }

        // Whoever has no server yet also needs to get to settings.
        if view.snapshot.servers.is_empty() {
            self.me_button(ui, view, col.right(), layout.pane.bottom() - 68.0);
        } else {
            self.bottom_call_bar(ui, layout, view);
        }
    }

    pub fn new_group(&mut self, ui: &mut Ui, layout: Layout, view: &View, id: ServerId) {
        let Some(server) = view.snapshot.servers.iter().find(|s| s.id == id) else { return };
        let p = pal(ui.ctx());
        let col = column(layout);
        let top = title_top(layout);
        let (x, width) = (col.left(), col.width());
        TITLE.paint(ui, pos2(x, top), &t().new_group, p.ink, width);
        let label = fill(&t().group_name_in, &[("server", &server.name)]);
        SMALL.paint(ui, pos2(x, top + 66.0), &label, p.soft, width);
        let field = Rect::from_min_size(pos2(x, top + 96.0), vec2(width, 60.0));
        let create = Big {
            id: "group name",
            label: &t().group_name,
            hint: &t().group_name_example,
            limit: MAX_NAME_CHARS,
            focus: self.opened,
            action: &t().create,
            kind: Kind::Full,
        };
        if big_field(ui, field, &mut self.group_name, &create) {
            match clean_name(&self.group_name) {
                Ok(name) => {
                    self.client.send(ClientMsg::CreateGroup { server: id, name });
                    self.go(Screen::Server(id));
                }
                Err(e) => self.toast(i18n::refusal(e)),
            }
        }
        self.bottom_call_bar(ui, layout, view);
    }

    pub fn confirm(&mut self, ui: &mut Ui, layout: Layout, view: &View, what: Confirm) {
        let (Confirm::DeleteServer(id)
        | Confirm::LeaveServer(id)
        | Confirm::DeleteGroup(id, _)
        | Confirm::RemoveMember(id, _)
        | Confirm::NewCode(id)) = what;
        let Some(server) = view.snapshot.servers.iter().find(|s| s.id == id) else { return };
        let (title, text, action, msg) = match what {
            Confirm::DeleteServer(_) => (
                fill(&t().delete_title, &[("name", &server.name)]),
                &t().delete_server_text,
                &t().delete_server,
                Some(ClientMsg::DeleteServer(id)),
            ),
            Confirm::LeaveServer(_) => (
                fill(&t().leave_title, &[("name", &server.name)]),
                &t().leave_server_text,
                &t().leave_server,
                Some(ClientMsg::LeaveServer(id)),
            ),
            Confirm::DeleteGroup(_, group) => {
                let Some(group) = server.groups.iter().find(|g| g.id == group) else {
                    return self.go(Screen::Home);
                };
                (
                    fill(&t().delete_title, &[("name", &group.name)]),
                    &t().delete_group_text,
                    &t().delete_group,
                    Some(ClientMsg::DeleteGroup(group.id)),
                )
            }
            Confirm::RemoveMember(_, user) => {
                let Some(member) = server.members.iter().find(|m| m.user == user) else {
                    return self.go(Screen::Server(id));
                };
                let text = if self.code_of(server).is_some() { &t().remove_member_text } else { &t().remove_member_lost_text };
                (
                    fill(&t().remove_title, &[("name", &member.name)]),
                    text,
                    &t().remove_member,
                    None,
                )
            }
            Confirm::NewCode(_) => {
                // Without the old key there is no telling who had it: they are not sent the new one.
                let text = if self.code_of(server).is_some() { &t().new_code_text } else { &t().new_code_lost_text };
                (t().new_code_title.clone(), text, &t().new_code, None)
            }
        };
        let back = if matches!(what, Confirm::DeleteGroup(..)) { Screen::Home } else { Screen::Server(id) };
        let p = pal(ui.ctx());
        let col = column(layout);
        let (x, width) = (col.left(), col.width());
        let top = title_top(layout);
        let galley = TITLE.layout(ui, &title, p.ink, width, 2);
        let below = top + galley.size().y + 16.0;
        ui.painter().galley(pos2(x, top), galley, p.ink);
        let galley = BODY.layout(ui, text, p.soft, width, 3);
        let row = below + galley.size().y + 24.0;
        ui.painter().galley(pos2(x, below), galley, p.soft);

        let keep = button(ui, pos2(x, row), &t().keep_as_is, Kind::Full);
        if keep.clicked() {
            return self.go(back);
        }
        if button(ui, pos2(keep.rect.right() + 12.0, row), action, Kind::Light).clicked() {
            match what {
                // These two make a new key first.
                Confirm::RemoveMember(server, user) => {
                    let servers = view.snapshot.servers.iter().find(|s| s.id == server);
                    let epoch = servers.and_then(|s| s.access.as_ref()).map_or(0, |a| a.epoch);
                    self.client.remove_member(server, user);
                    self.removing = Some((server, user, epoch));
                }
                Confirm::NewCode(server) => self.client.new_code(server),
                _ => {}
            }
            if let Some(msg) = msg {
                self.client.send(msg);
            }
            self.go(if matches!(what, Confirm::LeaveServer(_) | Confirm::DeleteServer(_)) {
                Screen::Home
            } else {
                back
            });
        }
    }
}
