-- ORPHEUS Layer 3 Privileged Lua 5.4 Super-Mod (ABI v3): Custom Skins & Golden Weapons
-- Runs above Layer 1 (base game) and Layer 2 (native OW1 Workshop) with zero conflict.
-- Launch with: orpheus play --mod-script assets/mods/custom_skins.lua
-- Chat commands:
--   !skin <0xGUID_or_name>  -> live in-match skin override (20505 preload + WITH_SKIN swap)
--   !gold on | off          -> toggle golden weapon skin override
--   !clearskin              -> restore the player's originally equipped skin

return {
    abi = 3,
    info = {
        name = "Custom Skins Super-Mod",
        version = "3.0.0",
        author = "ORPHEUS",
        description = "Layer 3 custom skin and golden weapon override via chat commands.",
    },

    on_chat = function(ctx, sender, text, world)
        local target = ctx.sender_entity
        if not target and ctx.players and #ctx.players > 0 then
            target = ctx.players[1].entity
        end
        if not target then
            return nil
        end

        local trimmed = text:match("^%s*(.-)%s*$")
        local skin_arg = trimmed:match("^!skin%s+(.+)$")
        if skin_arg then
            return {
                { kind = "set_skin", entity = target, skin = skin_arg },
                { kind = "broadcast_chat", text = "[Super-Mod] Applied custom skin " .. skin_arg .. " to " .. sender },
            }
        end

        local gold_arg = trimmed:match("^!gold%s+(%S+)$")
        if gold_arg then
            local enable = (gold_arg == "on" or gold_arg == "1" or gold_arg == "true")
            return {
                { kind = "set_weapon_skin", entity = target, golden = enable },
                { kind = "broadcast_chat", text = "[Super-Mod] Golden weapon " .. (enable and "ON" or "OFF") .. " for " .. sender },
            }
        end

        if trimmed == "!clearskin" then
            return {
                { kind = "clear_skin_override", entity = target },
                { kind = "broadcast_chat", text = "[Super-Mod] Restored base skin for " .. sender },
            }
        end

        return nil
    end,
}
