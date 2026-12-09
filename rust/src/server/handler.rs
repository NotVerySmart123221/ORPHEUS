use crate::lobby_practice;
use crate::server::LobbyCtx;
use crate::server::launcher::{self, MatchLaunchSpec};
use crate::server::router::Opcode;
use orpheus_lobby::lobby_gallery::EquipRequest;
use orpheus_lobby::lobby_lootbox::{OpenBoxRequest, PurchaseRequest};
use orpheus_lobby::lobby_mode_rules::{CareerProfileRequest, owl_live_reply, player_names_reply};
use orpheus_lobby::lobby_player_messages::SettingsRequest;
use orpheus_lobby::lobby_transport::LobbyMessage;
use orpheus_macro::recv;
use std::io;
use std::time::{SystemTime, UNIX_EPOCH};
#[recv(ReqChatPost, ReqChatGetMember)]
fn handle_chat(ctx: &mut LobbyCtx<'_, '_>, m: &LobbyMessage) -> Result<(), std::io::Error> {
    let _handled = ctx.lobby.chat_request(ctx.lease, m, ctx.session)?;
    Ok(())
}
#[recv(
    ReqSettingsBlock78,
    ReqSettingsBlock108,
    ReqSettingsBlock10D,
    ReqSettingsBlock120
)]
fn handle_settings(ctx: &mut LobbyCtx<'_, '_>, m: &LobbyMessage) -> Result<(), std::io::Error> {
    if let Some(settings) = SettingsRequest::read(&m) {
        if let Err(error) = settings.apply(&ctx.login.account) {
            eprintln!("[lobby] ignoring invalid settings update: {error}");
        }
    }
    Ok(())
}
#[recv(ReqUxState)]
fn handle_ux_state(ctx: &mut LobbyCtx<'_, '_>, m: &LobbyMessage) -> Result<(), std::io::Error> {
    if let Some(ux) = crate::lobby_player_messages::UxStateRequest::read(&m) {
        match ux.apply(&ctx.login.account) {
            Ok(reply) => {
                ctx.session.send(&reply)?;
            }
            Err(error) => {
                eprintln!("[lobby] ignoring invalid UX state update: {error}");
            }
        }
    }
    Ok(())
}
#[recv(ReqSeasonSeen)]
fn handle_season_seen(ctx: &mut LobbyCtx<'_, '_>, m: &LobbyMessage) -> Result<(), std::io::Error> {
    if let Some(seen) = crate::lobby_ranked::SeasonSeenRequest::read(&m) {
        if let Err(error) = seen.apply(&ctx.login.account) {
            eprintln!("[lobby] ignoring invalid season-seen update: {error}");
        }
    }
    Ok(())
}

#[recv(ReqEquip)]
fn handle_equip(ctx: &mut LobbyCtx<'_, '_>, m: &LobbyMessage) -> Result<(), std::io::Error> {
    if let Some(equip) = EquipRequest::read(&m) {
        if let Some(equipped) = equip.apply(&ctx.login, &ctx.lobby.collection, ctx.wall_time)? {
            if let (Some(seat), Some(skin)) = (&ctx.lease.seat, equipped.skin) {
                ctx.lobby
                    .game
                    .update_skin(&seat.handoff, equip.hero, skin)?;
            }
            for message in equipped.messages {
                ctx.session.send(&message)?;
            }
        }
    }
    Ok(())
}

#[recv(ReqOpenBox)]
fn handle_open_lootbox(ctx: &mut LobbyCtx<'_, '_>, m: &LobbyMessage) -> Result<(), std::io::Error> {
    if let Some(open_box) = OpenBoxRequest::read(&m) {
        for message in
            ctx.lobby
                .lootbox
                .open_box(&ctx.login, &ctx.lobby.collection, open_box.box_id)?
        {
            ctx.session.send(&message)?;
        }
    }
    Ok(())
}

#[recv(ReqPurchase)]
fn handle_purchase_unlock(
    ctx: &mut LobbyCtx<'_, '_>,
    m: &LobbyMessage,
) -> Result<(), std::io::Error> {
    if let Some(purchase) = PurchaseRequest::read(m) {
        for message in
            ctx.lobby
                .lootbox
                .purchase(&ctx.login, &ctx.lobby.collection, purchase.guid)?
        {
            ctx.session.send(&message)?;
        }
    }
    Ok(())
}

#[recv(ReqCareerProfile)]
fn handle_career_profile(
    ctx: &mut LobbyCtx<'_, '_>,
    m: &LobbyMessage,
) -> Result<(), std::io::Error> {
    if let Some(career) = CareerProfileRequest::read(m) {
        let now_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_secs();
        let cards = {
            let profile = ctx.login.account.profile();
            ctx.lobby
                .arcade
                .state(&profile, ctx.lobby.ranked.season(&profile), now_secs)?
                .competitive_cards
        };
        for message in career.reply(
            &ctx.login,
            &ctx.lobby.collection,
            &ctx.lobby.ranked,
            &cards,
            now_secs,
        )? {
            ctx.session.send(&message)?;
        }
    }
    Ok(())
}

#[recv(ReqNameQuery)]
fn handle_player_names(ctx: &mut LobbyCtx<'_, '_>, m: &LobbyMessage) -> Result<(), std::io::Error> {
    if let Some(reply) = player_names_reply(m, &ctx.lobby.accounts)? {
        ctx.session.send(&reply)?;
    }
    Ok(())
}

#[recv(ReqOwlLive)]
fn handle_owl_live(ctx: &mut LobbyCtx<'_, '_>, m: &LobbyMessage) -> Result<(), std::io::Error> {
    if let Some(reply) = owl_live_reply(m) {
        ctx.session.send(&reply)?;
    }
    Ok(())
}

#[recv(ReqQueueCancel, ReqQueueCancelAlt)]
fn handle_matchmake_cancel(
    _ctx: &mut LobbyCtx<'_, '_>,
    _m: &LobbyMessage,
) -> Result<(), std::io::Error> {
    Ok(())
}
#[recv(
    ReqCustomGameBrowserAll,
    ReqCustomGameBrowser1,
    ReqCustomGameBrowser2,
    ReqCustomGameBrowserFilter
)]
#[recv(ReqCustomGameJoinLobby, ReqCustomGameLeaveLobby, ReqCustomGameJoin)]
#[recv(
    ReqCustomGameSaveSettings,
    ReqCustomGameMapSettings,
    ReqCustomGameModeSettings,
    ReqCustomGameSettingsPart3,
    ReqCustomGameSettingsPart4,
    ReqCustomGameLastSettingsPart
)]
#[recv(ReqCustomGameMovePlayer, ReqCustomGameRoomAction, ReqCustomGameRename)]
fn handle_custom_game(ctx: &mut LobbyCtx<'_, '_>, m: &LobbyMessage) -> Result<(), std::io::Error> {
    ctx.lobby
        .custom_rooms
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .request(
            ctx.lobby,
            ctx.login,
            ctx.session,
            m,
            ctx.lease.seat.as_ref(),
            ctx.browser_init,
        )?;
    Ok(())
}

#[recv(ReqCustomGameCreate)]
fn handle_create_or_practice(
    ctx: &mut LobbyCtx<'_, '_>,
    m: &LobbyMessage,
) -> Result<(), std::io::Error> {
    if ctx
        .lobby
        .custom_rooms
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .request(
            ctx.lobby,
            ctx.login,
            ctx.session,
            m,
            ctx.lease.seat.as_ref(),
            ctx.browser_init,
        )?
    {
        return Ok(());
    }
    if !lobby_practice::is_request(m) {
        return Ok(());
    }
    if ctx.lobby.seat_is_active(ctx.lease)? {
        return Ok(());
    }
    ctx.lobby
        .leave_custom_room_before_launch(ctx.lease, ctx.session)?;
    let seat = launcher::launch_solo_match(
        ctx.lobby,
        ctx.login,
        MatchLaunchSpec::PracticeRange,
        |message| ctx.session.send(message),
    )?;
    ctx.lease.set_seat(seat);
    Ok(())
}

#[recv(ReqArcade, ReqRoleQueueJoin, ReqRoleQueueJoinPass)]
fn handle_matchmake_queue(
    ctx: &mut LobbyCtx<'_, '_>,
    m: &LobbyMessage,
) -> Result<(), std::io::Error> {
    let Some((card, key)) = lobby_practice::matchmake_queue(m) else {
        return Ok(());
    };
    if ctx.lobby.seat_is_active(ctx.lease)? {
        return Ok(());
    }
    ctx.lobby
        .leave_custom_room_before_launch(ctx.lease, ctx.session)?;
    let seat = launcher::launch_solo_match(
        ctx.lobby,
        ctx.login,
        MatchLaunchSpec::Queue {
            card,
            key,
            wall_time: ctx.wall_time,
        },
        |message| ctx.session.send(message),
    )?;
    if seat.is_some() {
        ctx.lease.set_seat(seat);
    }
    Ok(())
}
