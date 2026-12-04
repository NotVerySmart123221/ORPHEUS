-- ORPHEUS Layer 3 Privileged Lua 5.4 Super-Mod (ABI v3): One-Key Ultimate ("一键大招")
-- Runs above Layer 1 (base game) and Layer 2 (native OW1 Workshop) with zero conflict.
-- Launch with: orpheus play --mod-script assets/mods/one_key_ultimate.lua
-- Usage:
--   Press Interact (F) in-game or type !ult in chat to instantly charge 100% ultimate
--   and fire the hero's ultimate ability immediately.

return {
    abi = 3,
    info = {
        name = "One-Key Ultimate Super-Mod",
        version = "3.0.0",
        author = "ORPHEUS",
        description = "Press Interact (F) or type !ult for instant 100% ultimate activation.",
    },

    on_button = function(ctx, player, button, pressed, world)
        if pressed and button == "interact" then
            return {
                { kind = "trigger_ultimate", entity = player.entity },
                { kind = "announce", text = "[Super-Mod] One-Key Ultimate activated for " .. player.name },
            }
        end
        return nil
    end,

    on_chat = function(ctx, sender, text, world)
        local trimmed = text:match("^%s*(.-)%s*$")
        if trimmed == "!ult" then
            local target = ctx.sender_entity
            if not target and ctx.players and #ctx.players > 0 then
                target = ctx.players[1].entity
            end
            if target then
                return {
                    { kind = "trigger_ultimate", entity = target },
                    { kind = "broadcast_chat", text = "[Super-Mod] Instant ultimate triggered for " .. sender },
                }
            end
        end
        return nil
    end,
}
