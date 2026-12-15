//! "Browse channels" dialog: lists open public channels in the active
//! community so the viewer can filter, preview, or join them directly.

use super::channel_menu::join_error;
use super::message::channel_icon;
use super::modal::{Dismissed, OpenChannel, OpenConversation, error, note};
use super::overlay::{self, Align, Dismiss};
use super::search_kit::{match_name, matched_label};
use crate::community::Community;
use buzz_relay_client::lifecycle::Action;
use buzz_relay_client::{
    ChannelSummary, ChannelType, PublicChannels, RosterStatus, Visibility,
};
use buzz_ui::{
    ActiveTheme, Button, ButtonSize, ButtonVariant, Dialog, Icon, IconButton, IconButtonSize,
    IconName, Menu, MenuItem, SearchField, Spinner, Surface, TypeStyled,
};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

/// Opens the "Create a channel" dialog from Browse channels.
pub type OnCreateChannel = Rc<dyn Fn(&mut Window, &mut App)>;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Filter {
    #[default]
    NotJoined,
    All,
}

impl Filter {
    fn label(self) -> &'static str {
        match self {
            Self::NotJoined => "Not joined",
            Self::All => "All public",
        }
    }
}

pub struct BrowseChannelsDialog {
    community: Entity<Community>,
    input: Entity<InputState>,
    filter: Filter,
    filter_open: bool,
    loading: bool,
    loaded: Option<Result<PublicChannels, String>>,
    joining: HashSet<String>,
    errors: HashMap<String, SharedString>,
    on_open: OpenChannel,
    on_open_conversation: OpenConversation,
    on_create_channel: Option<OnCreateChannel>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<Dismissed> for BrowseChannelsDialog {}

impl BrowseChannelsDialog {
    pub fn new(
        community: Entity<Community>,
        on_open: OpenChannel,
        on_open_conversation: OpenConversation,
        on_create_channel: Option<OnCreateChannel>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Filter channels…"));
        input.update(cx, |state, cx| state.focus(window, cx));
        let input_sub = cx.subscribe_in(&input, window, |_, _, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        let community_sub = cx.observe_in(&community, window, |this, community, window, cx| {
            if this.loaded.is_none()
                && !this.loading
                && community.read(cx).snapshot.roster == RosterStatus::Ready
            {
                this.refresh(window, cx);
            } else {
                cx.notify();
            }
        });
        let mut dialog = Self {
            community,
            input,
            filter: Filter::NotJoined,
            filter_open: false,
            loading: false,
            loaded: None,
            joining: HashSet::new(),
            errors: HashMap::new(),
            on_open,
            on_open_conversation,
            on_create_channel,
            _subscriptions: vec![input_sub, community_sub],
        };
        if dialog.community.read(cx).snapshot.roster == RosterStatus::Ready {
            dialog.refresh(window, cx);
        }
        dialog
    }

    fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.loading {
            return;
        }
        let session = self.community.read(cx).session.clone();
        self.loading = true;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result = session.list_public_channels().await;
            let _ = this.update(cx, |this, cx| {
                this.loading = false;
                this.loaded = Some(result);
                cx.notify();
            });
        })
        .detach();
    }

    fn join(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.joining.contains(&id) {
            return;
        }
        self.joining.insert(id.clone());
        self.errors.remove(&id);
        let session = self.community.read(cx).session.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = session.channel_action(Action::Join, &id).await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.joining.remove(&id);
                match result {
                    Ok(()) => {
                        let open = this.on_open_conversation.clone();
                        cx.emit(Dismissed);
                        open(id, window, cx);
                    }
                    Err(err) => {
                        this.errors.insert(id, join_error(err).into());
                        cx.notify();
                    }
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn dismiss_filter(cx: &Context<Self>) -> Dismiss {
        let weak = cx.entity().downgrade();
        Rc::new(move |_, cx| {
            let _ = weak.update(cx, |this, cx| {
                this.filter_open = false;
                cx.notify();
            });
        })
    }

    fn filter_select(
        &self,
        not_joined_count: usize,
        all_count: usize,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let option_label = |filter: Filter| match filter {
            Filter::NotJoined => format!("{} ({not_joined_count})", filter.label()),
            Filter::All => format!("{} ({all_count})", filter.label()),
        };
        let menu = self.filter_open.then(|| {
            let mut menu = Menu::new();
            for filter in [Filter::NotJoined, Filter::All] {
                let selected = self.filter == filter;
                menu = menu.child(
                    MenuItem::new(
                        SharedString::from(format!("browse-filter-{filter:?}")),
                        option_label(filter),
                    )
                    .checked(selected)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.filter = filter;
                        this.filter_open = false;
                        cx.notify();
                    })),
                );
            }
            overlay::dropdown(window, Align::End, menu, Self::dismiss_filter(cx))
        });
        div()
            .relative()
            .flex_none()
            .child(
                Button::new("browse-channel-filter", self.filter.label())
                    .compact_select()
                    .size(ButtonSize::Sm)
                    .surface(Surface::Floating)
                    .icon_end(if self.filter_open {
                        IconName::CaretUp
                    } else {
                        IconName::CaretDown
                    })
                    .when(!self.filter_open, |b| b.tooltip("Filter channels"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.filter_open = !this.filter_open;
                        cx.notify();
                    })),
            )
            .children(menu)
            .into_any_element()
    }

    fn channel_row(
        &self,
        item: &ListedChannel,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let c = *cx.colors();
        let ix = c.interaction(Surface::Floating);
        let channel = item.channel.clone();
        let id = channel.id.clone();
        let joining = self.joining.contains(&id);
        let err = self.errors.get(&id).cloned();
        let detail = channel_detail(&channel);
        let joinable = !item.joined && is_joinable(&channel);
        let preview_channel = channel.clone();
        let join_id = id.clone();

        let mut row = div()
            .id(SharedString::from(format!("browse-channel-{id}")))
            .flex()
            .items_center()
            .gap(rems(0.75))
            .min_h(rems(2.75))
            .px(rems(0.75))
            .py(rems(0.5))
            .rounded(px(11.))
            .cursor_pointer()
            .hover(move |s| s.bg(ix.row_hover))
            .on_click(cx.listener(move |this, _, window, cx| {
                let open = this.on_open.clone();
                cx.emit(Dismissed);
                open(&preview_channel, None, window, cx);
            }))
            .child(
                div()
                    .flex_none()
                    .text_color(c.text_subtle)
                    .child(Icon::new(channel_icon(&channel)).size(16.)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .min_w_0()
                    .flex_1()
                    .child(
                        div()
                            .text_body_sm()
                            .text_color(c.text_standard)
                            .truncate()
                            .child(matched_label(channel.name.clone(), &item.positions)),
                    )
                    .children(detail.map(|text| {
                        div()
                            .text_caption()
                            .text_color(c.text_subtle)
                            .truncate()
                            .child(text)
                    })),
            );

        if item.joined {
            row = row.child(
                div()
                    .flex_none()
                    .px(rems(0.5))
                    .text_caption()
                    .text_color(c.text_subtle)
                    .child("Joined"),
            );
        } else if joinable {
            row = row.child(
                div()
                    .flex_none()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        Button::new(SharedString::from(format!("browse-join-{id}")), "Join")
                            .size(ButtonSize::Sm)
                            .variant(ButtonVariant::Subtle)
                            .surface(Surface::Floating)
                            .loading(joining)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.join(join_id.clone(), window, cx);
                            })),
                    ),
            );
        }

        if let Some(err) = err {
            div()
                .flex()
                .flex_col()
                .child(row)
                .child(div().px(rems(0.75)).pb(rems(0.25)).child(error(err, cx)))
                .into_any_element()
        } else {
            row.into_any_element()
        }
    }
}

impl Render for BrowseChannelsDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = *cx.colors();
        let community = self.community.read(cx);
        let community_name = community.name();
        let snapshot = community.snapshot.clone();
        let query = self.input.read(cx).value().to_string();

        let joined_public = joined_public_channels(&snapshot.channels);
        let joined_ids: HashSet<&str> = snapshot.channels.iter().map(|c| c.id.as_str()).collect();
        let unjoined: Vec<ChannelSummary> = match &self.loaded {
            Some(Ok(page)) => page
                .channels
                .iter()
                .filter(|c| !joined_ids.contains(c.id.as_str()))
                .cloned()
                .collect(),
            _ => Vec::new(),
        };
        let partial = matches!(&self.loaded, Some(Ok(page)) if page.partial);
        let not_joined_count = unjoined.len();
        let all_count = not_joined_count + joined_public.len();

        let mut list = div().flex().flex_col().gap(rems(0.125));
        match (&snapshot.roster, &self.loaded) {
            (RosterStatus::Loading, _) | (_, None) if self.loading || snapshot.roster == RosterStatus::Loading => {
                list = list.child(
                    div()
                        .flex()
                        .justify_center()
                        .py(rems(2.))
                        .child(Spinner::new().size(24.)),
                );
            }
            (RosterStatus::Error(err), _) => {
                list = list.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(rems(0.5))
                        .p(rems(0.75))
                        .child(error(err.clone(), cx)),
                );
            }
            (_, Some(Err(err))) => {
                list = list.child(
                    div()
                        .flex()
                        .flex_col()
                        .items_start()
                        .gap(rems(0.5))
                        .p(rems(0.75))
                        .child(error(format!("Couldn’t load public channels: {err}"), cx))
                        .child(
                            Button::new("browse-retry", "Retry")
                                .outline()
                                .size(ButtonSize::Sm)
                                .surface(Surface::Floating)
                                .on_click(cx.listener(|this, _, window, cx| this.refresh(window, cx))),
                        ),
                );
            }
            (_, Some(Ok(_))) | (_, None) => {
                let items = visible_channels(
                    &unjoined,
                    &joined_public,
                    self.filter,
                    &query,
                );
                if items.is_empty() {
                    let message = if !query.trim().is_empty() {
                        "No channels match your filter."
                    } else if self.filter == Filter::NotJoined && !joined_public.is_empty() {
                        "You’ve joined all public channels."
                    } else {
                        "No public channels found."
                    };
                    list = list.child(note(message, cx));
                } else {
                    for item in &items {
                        list = list.child(self.channel_row(item, cx));
                    }
                }
                if partial {
                    list = list.child(note(
                        "Showing only the first page of public channels.",
                        cx,
                    ));
                }
            }
        }

        let mut dialog = Dialog::new("browse-channels", "Browse channels")
            .description(format!("Join public channels in {community_name}."))
            .compact_header_gap()
            .compact_footer_gap()
            .header_action(
                IconButton::new("browse-channels-refresh", IconName::ArrowsClockwise)
                    .size(IconButtonSize::Sm)
                    .surface(Surface::Floating)
                    .tooltip("Refresh channels")
                    .disabled(self.loading || snapshot.roster != RosterStatus::Ready)
                    .on_click(cx.listener(|this, _, window, cx| this.refresh(window, cx))),
            )
            .on_close(cx.listener(|_, _, _, cx| cx.emit(Dismissed)))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(rems(0.75))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(rems(0.5))
                            .child(
                                div().flex_1().min_w_0().child(
                                    SearchField::new(&self.input).surface(Surface::Floating),
                                ),
                            )
                            .when(self.loaded.is_some(), |this| {
                                this.child(self.filter_select(
                                    not_joined_count,
                                    all_count,
                                    window,
                                    cx,
                                ))
                            }),
                    )
                    .child(
                        div()
                            .id("browse-channel-list")
                            .h(px(360.))
                            .overflow_y_scroll()
                            .p(rems(0.25))
                            .rounded(px(12.))
                            .border_1()
                            .border_color(c.border_standard)
                            .child(list),
                    ),
            );

        if let Some(create) = self.on_create_channel.clone() {
            dialog = dialog.footer_leading(
                Button::new("browse-create-channel", "Create channel")
                    .variant(ButtonVariant::Subtle)
                    .surface(Surface::Floating)
                    .icon(IconName::Plus)
                    .on_click(cx.listener(move |_, _, window, cx| {
                        cx.emit(Dismissed);
                        create(window, cx);
                    })),
            );
        }

        dialog
            .footer(
                Button::new("browse-close", "Done")
                    .outline()
                    .surface(Surface::Floating)
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(Dismissed))),
            )
            .into_any_element()
    }
}

struct ListedChannel {
    channel: ChannelSummary,
    joined: bool,
    positions: Vec<usize>,
    rank: u8,
}

fn is_joinable(channel: &ChannelSummary) -> bool {
    matches!(
        channel.channel_type,
        Some(ChannelType::Stream | ChannelType::Forum)
    ) && !channel.archived
}

fn joined_public_channels(channels: &[ChannelSummary]) -> Vec<ChannelSummary> {
    channels
        .iter()
        .filter(|c| {
            !c.archived
                && !c.hidden
                && !c.private
                && !c.read_only
                && c.visibility == Some(Visibility::Public)
                && is_joinable(c)
        })
        .cloned()
        .collect()
}

fn visible_channels(
    unjoined: &[ChannelSummary],
    joined: &[ChannelSummary],
    filter: Filter,
    raw_query: &str,
) -> Vec<ListedChannel> {
    let lower = raw_query.trim().to_lowercase();
    let needle = lower.strip_prefix('#').unwrap_or(&lower);
    let source = unjoined
        .iter()
        .map(|channel| (channel, false))
        .chain(
            (filter == Filter::All)
                .then(|| joined.iter().map(|channel| (channel, true)))
                .into_iter()
                .flatten(),
        );
    let mut items: Vec<ListedChannel> = source
        .filter_map(|(channel, is_joined)| {
            if needle.is_empty() {
                return Some(ListedChannel {
                    channel: channel.clone(),
                    joined: is_joined,
                    positions: Vec::new(),
                    rank: 0,
                });
            }
            if let Some(found) = match_name(&channel.name, needle) {
                return Some(ListedChannel {
                    channel: channel.clone(),
                    joined: is_joined,
                    positions: found.positions,
                    rank: found.rank,
                });
            }
            let desc_matches = channel
                .description
                .as_deref()
                .is_some_and(|desc| desc.to_lowercase().contains(needle));
            desc_matches.then(|| ListedChannel {
                channel: channel.clone(),
                joined: is_joined,
                positions: Vec::new(),
                rank: 4,
            })
        })
        .collect();
    items.sort_by(|a, b| {
        a.rank
            .cmp(&b.rank)
            .then_with(|| {
                a.channel
                    .name
                    .to_lowercase()
                    .cmp(&b.channel.name.to_lowercase())
            })
            .then_with(|| a.channel.id.cmp(&b.channel.id))
    });
    items
}

fn channel_detail(channel: &ChannelSummary) -> Option<SharedString> {
    let mut parts: Vec<String> = Vec::new();
    if !channel.members.is_empty() {
        let count = channel.members.len();
        parts.push(if count == 1 {
            "1 member".into()
        } else {
            format!("{count} members")
        });
    }
    if let Some(description) = channel.description.as_deref() {
        let single_line = description.split_whitespace().collect::<Vec<_>>().join(" ");
        if !single_line.is_empty() {
            parts.push(single_line);
        }
    }
    if parts.is_empty() && channel.channel_type == Some(ChannelType::Forum) {
        parts.push("Forum".into());
    }
    (!parts.is_empty()).then(|| parts.join(" · ").into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn channel(id: &str, name: &str, desc: Option<&str>, read_only: bool) -> ChannelSummary {
        ChannelSummary {
            id: id.into(),
            name: name.into(),
            description: desc.map(str::to_owned),
            visibility: Some(Visibility::Public),
            read_only,
            channel_type: Some(ChannelType::Stream),
            ..Default::default()
        }
    }

    #[test]
    fn filters_by_name_description_and_joined_state() {
        let unjoined = vec![
            channel("1", "design", Some("UI and brand"), true),
            channel("2", "random", Some("Coffee and design chats"), true),
        ];
        let joined = vec![channel("3", "general", Some("Everyone"), false)];

        let only_unjoined = visible_channels(&unjoined, &joined, Filter::NotJoined, "");
        assert_eq!(only_unjoined.len(), 2);
        assert_eq!(only_unjoined[0].channel.name, "design");
        assert_eq!(only_unjoined[1].channel.name, "random");

        let all = visible_channels(&unjoined, &joined, Filter::All, "");
        assert_eq!(all.len(), 3);
        assert_eq!(all[1].channel.name, "general");
        assert!(all[1].joined);

        // Name match ranks ahead of description match, and leading `#` is ignored.
        let filtered = visible_channels(&unjoined, &joined, Filter::All, "#design");
        assert_eq!(filtered.len(), 2);
        assert_eq!(filtered[0].channel.name, "design");
        assert!(!filtered[0].positions.is_empty());
        assert_eq!(filtered[1].channel.name, "random");
        assert!(filtered[1].positions.is_empty());
    }

    #[test]
    fn formats_detail_with_member_count_and_description() {
        let mut ch = channel("1", "design", Some("UI\n  and   brand"), true);
        ch.members = vec!["a".into(), "b".into()];
        assert_eq!(
            channel_detail(&ch).as_deref(),
            Some("2 members · UI and brand")
        );

        let mut single = channel("2", "solo", None, true);
        single.members = vec!["a".into()];
        assert_eq!(channel_detail(&single).as_deref(), Some("1 member"));

        let empty = channel("3", "quiet", None, true);
        assert_eq!(channel_detail(&empty), None);
    }
}
