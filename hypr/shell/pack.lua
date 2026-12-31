-- Where windows go on the canvas (canvas.lua): plain sums over rectangles
-- { x, y, w, h }, in px of the plane. Nothing of Hyprland's in here:
-- pack_test.lua runs it by itself.

local K = {}

-- How much dearer it gets away from the middle.
K.STEEP = 2
-- How dear the sides are that lie by another's: fewer holes.
K.HUG = 0.4

local EPS = 0.5
local abs, max, min, huge = math.abs, math.max, math.min, math.huge
local function clamp(v, a, b) return max(a, min(b, v)) end

local function copy(r) return { a = r.a, x = r.x, y = r.y, w = r.w, h = r.h } end
K.copy = copy

-- Nearer to each other than the gap.
local function hit(a, b, g)
    return a.x < b.x + b.w + g - EPS and b.x < a.x + a.w + g - EPS and a.y < b.y + b.h + g - EPS and b.y < a.y + a.h + g - EPS
end
K.hit = hit

local function free(r, all, g)
    for _, o in ipairs(all) do
        if hit(r, o, g) then return false end
    end
    return true
end

-- The shape they gather in: "round", "oval" (as wide for its height as the
-- screen, `wide`), "square", "rect" (so too).
local boxy, kx, ky = false, 1, 1
function K.shaped(shape, wide)
    boxy = shape == "square" or shape == "rect"
    local k = (shape == "oval" or shape == "rect") and math.sqrt(clamp(wide or 1, 0.25, 4)) or 1
    kx, ky = 1 / k, k
    return K
end

-- How far out its furthest corner is: the same all along the shape's edge.
local function far(r, x, y)
    local dx, dy = max(abs(r.x - x), abs(r.x + r.w - x)) * kx, max(abs(r.y - y), abs(r.y + r.h - y)) * ky
    local round = math.sqrt(dx * dx + dy * dy)
    -- (A little of the round one: of places by one side the middle first.)
    return boxy and max(dx, dy) * 0.9 + round * 0.1 or round
end

-- And how far that is for so much of them, packed with no holes.
local function reach_of(area) return boxy and math.sqrt(area) * 0.5 * (0.9 + 0.1 * math.sqrt(2)) or math.sqrt(area / math.pi) end

local function apart(a, b)
    local dx, dy = a.x + a.w / 2 - b.x - b.w / 2, a.y + a.h / 2 - b.y - b.h / 2
    return math.sqrt(dx * dx + dy * dy)
end

-- How much of its sides is right by the others.
local function sides(r, all, g)
    local s = 0
    for _, o in ipairs(all) do
        if hit(r, o, g + 2) then
            s = s + max(0, min(r.x + r.w, o.x + o.w) - max(r.x, o.x)) + max(0, min(r.y + r.h, o.y + o.h) - max(r.y, o.y))
        end
    end
    return s
end

-- The middle of them all, a bigger one counts for more.
function K.middle(all)
    local s, x, y = 0, 0, 0
    for _, r in ipairs(all) do
        local k = r.w * r.h
        s, x, y = s + k, x + (r.x + r.w / 2) * k, y + (r.y + r.h / 2) * k
    end
    if s == 0 then return 0, 0 end
    return x / s, y / s
end

-- Each place for `r` right by `o`: on its four sides, level with an end of
-- it, in the middle, or as near to where `r` is as it still touches; and
-- level with the ends of `more`. `level`: only those in line with something.
local function by(o, r, g, more, tell, level)
    local function along(at, size, oat, osize, key, len, go)
        local keep = min(size, osize) / 3
        local lo, hi = oat - size + keep, oat + osize - keep
        -- (Many are level with the same: told of once.)
        local told = {}
        local function once(v)
            if told[v] then return end
            told[v] = true
            go(v)
        end
        once(oat)
        if abs(osize - size) > EPS then
            once(oat + osize - size)
            once(oat + (osize - size) / 2)
        end
        if not level then once(clamp(at, lo, hi)) end
        if not more then return end
        for i = 1, #more do
            local a = more[i][key]
            local b = a + more[i][len]
            local v = b - size
            if a > lo and a < hi then once(a) end
            if v > lo and v < hi then once(v) end
            v = b + g
            if v > lo and v < hi then once(v) end
            v = a - g - size
            if v > lo and v < hi then once(v) end
        end
    end
    along(r.y, r.h, o.y, o.h, "y", "h", function(y)
        tell(o.x + o.w + g, y, 1)
        tell(o.x - g - r.w, y, 3)
    end)
    along(r.x, r.w, o.x, o.w, "x", "w", function(x)
        tell(x, o.y + o.h + g, 2)
        tell(x, o.y - g - r.h, 4)
    end)
end

-- `r` where nobody has to move for it: where it is, else the nearest place
-- beside one of the others.
function K.spare(r, all, g)
    if free(r, all, g) then return r.x, r.y end
    local best, bx, by_ = huge, r.x, r.y
    local t = copy(r)
    for _, o in ipairs(all) do
        by(o, r, g, all, function(x, y, side)
            t.x, t.y = x, y
            local v = apart(t, r) + side * 0.01
            if v < best and free(t, all, g) then best, bx, by_ = v, x, y end
        end)
    end
    return bx, by_
end

-- `r` drawn to the ends of those near it, along each way by itself.
function K.drawn(r, all, g, reach)
    local dx, dy
    local function try(best, d) return (abs(d) <= reach and (not best or abs(d) < abs(best))) and d or best end
    for _, o in ipairs(all) do
        local near_x = r.x < o.x + o.w + g + reach and o.x < r.x + r.w + g + reach
        local near_y = r.y < o.y + o.h + g + reach and o.y < r.y + r.h + g + reach
        if near_x and near_y then
            for _, v in ipairs({ o.x, o.x + o.w - r.w, o.x + o.w + g, o.x - g - r.w }) do dx = try(dx, v - r.x) end
            for _, v in ipairs({ o.y, o.y + o.h - r.h, o.y + o.h + g, o.y - g - r.h }) do dy = try(dy, v - r.y) end
        end
    end
    return r.x + (dx or 0), r.y + (dy or 0)
end

-- Where in the island `r` goes when held there: right by one of the others,
-- also where there is no room yet: they make way for it.
function K.slot(r, all, g)
    local best, bx, by_ = huge, r.x, r.y
    local t = copy(r)
    for _, o in ipairs(all) do
        by(o, r, g, all, function(x, y, side)
            t.x, t.y = x, y
            local v = apart(t, r) + side * 0.01
            if v < best then best, bx, by_ = v, x, y end
        end, true)
    end
    return bx, by_
end

-- A new one by the one it was opened from, towards the middle of the island;
-- to the right rather than below. `spare`: only where there is room.
function K.child(w, h, o, all, g, spare)
    local cx, cy = K.middle(all)
    local t, best, bx, by_ = { x = o.x + o.w + g, y = o.y, w = w, h = h }, huge, nil, nil
    by(o, copy(t), g, nil, function(x, y, side)
        t.x, t.y = x, y
        if spare and not free(t, all, g) then return end
        local over = 0
        for _, q in ipairs(all) do
            if hit(t, q, g) then
                over = over + max(0, min(t.x + w, q.x + q.w) - max(t.x, q.x)) * max(0, min(t.y + h, q.y + q.h) - max(t.y, q.y))
            end
        end
        local v = (spare and 0 or far(t, cx, cy)) + over / (w * h) * min(w, h) * 0.3 + side * min(w, h) * (spare and 1 or 0.08)
        if v < best then best, bx, by_ = v, x, y end
    end)
    if bx then return bx, by_ end
    return K.spare({ x = o.x + o.w + g, y = o.y, w = w, h = h }, all, g)
end

-- All of them together round their middle, each touching another, none over
-- another. The first of `all` stays where it is (the first `n`); the nearest
-- to it find their places first, so they part from it outwards. `calm`: how
-- dear it is to go far from where one was.
function K.island(all, g, calm, cx, cy, n)
    if not cx then cx, cy = K.middle(all) end
    local first = all[1]
    if not first then return {} end
    local rest = {}
    n = min(n or 1, #all)
    for i = n + 1, #all do rest[#rest + 1] = { r = all[i], d = apart(all[i], first), i = i } end
    table.sort(rest, function(a, b) return a.d < b.d or (a.d == b.d and a.i < b.i) end)
    -- How big the whole would be: past that it is dear.
    local area = 0
    for _, r in ipairs(all) do area = area + (r.w + g) * (r.h + g) end
    local size = reach_of(area)
    local out = {}
    for i = 1, n do out[i] = copy(all[i]) end
    for _, q in ipairs(rest) do
        local r = q.r
        local t, best, bx, by_ = copy(r), huge, r.x, r.y
        -- The side of the first it was on: it does not change over.
        local dx, dy = r.x + r.w / 2 - first.x - first.w / 2, r.y + r.h / 2 - first.y - first.h / 2
        if abs(dx) > abs(dy) then dy = 0 else dx = 0 end
        for _, o in ipairs(out) do
            by(o, r, g, out, function(x, y, side)
                t.x, t.y = x, y
                local f = far(t, cx, cy) / size
                local over = (t.x + r.w / 2 - first.x - first.w / 2) * dx + (t.y + r.h / 2 - first.y - first.h / 2) * dy < 0
                local v = size * f ^ K.STEEP + (over and size or 0) + calm * apart(t, r) + side * 0.01
                if v - K.HUG * (r.w + r.h) * 2 < best and free(t, out, g) then v = v - K.HUG * sides(t, out, g) else v = huge end
                if v < best then best, bx, by_ = v, x, y end
            end)
        end
        t.x, t.y = bx, by_
        out[#out + 1] = t
    end
    return out
end

-- In rows one under another, those of a height in one, each row round the
-- middle: where one with corners is best begun.
function K.rows(all, g)
    local area, wide = 0, 0
    for _, r in ipairs(all) do area, wide = area + (r.w + g) * (r.h + g), max(wide, r.w) end
    local cx, cy = K.middle(all)
    local order = {}
    for i, r in ipairs(all) do order[i] = { r = r, i = i } end
    -- (As they lay from the left within a height: less flying about.)
    table.sort(order, function(a, b)
        if abs(a.r.h - b.r.h) > EPS then return a.r.h > b.r.h end
        if a.r.x ~= b.r.x then return a.r.x < b.r.x end
        return a.i < b.i
    end)
    local best, out = huge, nil
    local aim = math.sqrt(area) * ky
    for _, k in ipairs({ 0.8, 0.9, 1, 1.1, 1.25, 1.4, 1.6 }) do
        local most = max(aim * k, wide + g)
        local rows, w, h = {}, 0, 0
        for _, q in ipairs(order) do
            local row = rows[#rows]
            if not row or row.w + q.r.w + g > most + EPS then
                row = { w = 0, h = q.r.h + g }
                rows[#rows + 1] = row
                h = h + row.h
            end
            row[#row + 1] = q.r
            row.w = row.w + q.r.w + g
            w = max(w, row.w)
        end
        local v = 1.5 * (w * h / area - 1) + 0.5 * math.log(w * kx / (h * ky)) ^ 2
        if v < best then
            best, out = v, {}
            local y = cy - h / 2
            for _, row in ipairs(rows) do
                local x = cx - row.w / 2
                for _, r in ipairs(row) do
                    local t = copy(r)
                    t.x, t.y = x, y
                    out[#out + 1], x = t, x + r.w + g
                end
                y = y + row.h
            end
        end
    end
    return out and K.whole(out, g) and out or nil
end

-- Put together anew for its shape alone, nobody minds where it was: as an
-- island, then each in turn, the furthest first, goes where it is better off
-- as long as all hang together. `rest_`: called after each of them; with many
-- it takes longer than Hyprland lets a script go on for (canvas.lua).
local ROUNDS, WEIGHED = 4, 6
function K.gather(all, g, rest_)
    if #all < 2 then return K.island(all, g, 0) end
    local out = K.island(K.from_middle(all), g, 0.05)
    if boxy then out = K.rows(all, g) or out end
    local area = 0
    for _, r in ipairs(out) do area = area + (r.w + g) * (r.h + g) end
    local size = reach_of(area)
    -- The middle of what is taken up, not of the windows: the whole is what is
    -- to have the shape.
    local function middle(of)
        local x0, y0, x1, y1 = huge, huge, -huge, -huge
        for _, r in ipairs(of) do x0, y0, x1, y1 = min(x0, r.x), min(y0, r.y), max(x1, r.x + r.w), max(y1, r.y + r.h) end
        return (x0 + x1) / 2, (y0 + y1) / 2, x1 - x0 + g, y1 - y0 + g
    end
    -- What all of it is worth. `r`: the one that is moved about; `held`: how
    -- much of their sides the rest have by each other.
    local function cost(of, r, rest, held)
        local cx, cy, w, h = middle(of)
        local v = 0
        -- One with corners is to be full to them, and of its proportions.
        if boxy then v = size * #of * (1.5 * (w * h / area - 1) + 0.5 * math.log(w * kx / (h * ky)) ^ 2) end
        for _, q in ipairs(of) do v = v + size * (far(q, cx, cy) / size) ^ (2 * K.STEEP) end
        return v - K.HUG * (held + sides(r, rest, g))
    end
    local function between(of)
        local s = 0
        for i, r in ipairs(of) do
            for j = i + 1, #of do s = s + sides(r, { of[j] }, g) end
        end
        return s
    end
    local best
    do
        local rest = { table.unpack(out, 2) }
        best = cost(out, out[1], rest, between(rest))
    end
    for _ = 1, ROUNDS do
        local better = false
        local cx, cy = middle(out)
        local turn = {}
        for i, r in ipairs(out) do turn[i] = { a = r, d = far(r, cx, cy), i = i } end
        table.sort(turn, function(a, b) return a.d > b.d or (a.d == b.d and a.i < b.i) end)
        for _, q in ipairs(turn) do
            local r = q.a
            local rest = {}
            for _, o in ipairs(out) do if o ~= r then rest[#rest + 1] = o end end
            local x, y, seen, places = r.x, r.y, {}, {}
            cx, cy = middle(rest)
            local held = between(rest)
            local limit, few = huge, {}
            for _, o in ipairs(rest) do
                by(o, r, g, rest, function(px, py)
                    local key = string.format("%.0f %.0f", px, py)
                    if seen[key] then return end
                    seen[key] = true
                    r.x, r.y = px, py
                    local v = size * (far(r, cx, cy) / size) ^ (2 * K.STEEP)
                    -- (Dearer than the best few whatever is beside it.)
                    if v - K.HUG * (r.w + r.h) * 2 > limit or not free(r, rest, g) then return end
                    v = v - K.HUG * sides(r, rest, g)
                    places[#places + 1] = { x = px, y = py, v = v }
                    few[#few + 1] = v
                    if #few > WEIGHED then
                        table.sort(few)
                        few[#few] = nil
                    end
                    if #few == WEIGHED then limit = max(table.unpack(few)) end
                end)
            end
            -- (All of it is dear to weigh: only the few best.)
            table.sort(places, function(a, b) return a.v < b.v or (a.v == b.v and (a.x < b.x or (a.x == b.x and a.y < b.y))) end)
            for i = 1, min(WEIGHED, #places) do
                r.x, r.y = places[i].x, places[i].y
                local v = cost(out, r, rest, held)
                if v < best - 1 and K.whole(out, g) then best, x, y, better = v, r.x, r.y, true end
            end
            r.x, r.y = x, y
            if rest_ then rest_() end
        end
        if not better then break end
    end
    return out
end

-- The window nearest to the middle of all first: what an island is put
-- together round when nobody asked for a place.
function K.from_middle(all)
    local cx, cy = K.middle(all)
    local out, n, best = {}, nil, huge
    for i, r in ipairs(all) do
        local d = apart(r, { x = cx, y = cy, w = 0, h = 0 })
        if d < best then n, best = i, d end
    end
    if n then out[1] = all[n] end
    for i, r in ipairs(all) do
        if i ~= n then out[#out + 1] = r end
    end
    return out
end

-- An edge taken to `v`: drawn to the sizes that go well. `r` as it was, `e`
-- one of l, r, t, b; `room` the size of the screen's room that way.
function K.stop(r, e, v, all, g, room, reach, fits)
    local flat = e == "l" or e == "r"
    local p, s, q, z = "x", "w", "y", "h"
    if not flat then p, s, q, z = "y", "h", "x", "w" end
    local on = e == "r" or e == "b"
    local fixed = on and r[p] or r[p] + r[s]
    local best, to = reach, nil
    local function try(at, more)
        local d = abs(at - v) - (more or 0)
        if abs(at - v) <= reach and d < best then best, to = d, at end
    end
    local function long(n) try(on and fixed + n or fixed - n) end
    -- Halves, thirds and all of the screen.
    for _, f in ipairs({ { 1, 1 }, { 1, 2 }, { 1, 3 }, { 2, 3 }, { 1, 4 }, { 3, 4 } }) do
        long((room + g) * f[1] / f[2] - g)
    end
    for _, o in ipairs(all) do
        -- Only those about it: one far off is not what is looked at.
        if hit(r, o, g + reach + (fits or 0)) then
            try(on and o[p] + o[s] or o[p], 4)
            try(on and o[p] - g or o[p] + o[s] + g, 4)
            long(o[s])
        end
    end
    return to or v, to ~= nil
end

-- How far that edge may go before it is in another's way.
function K.wall(r, e, v, all, g)
    for _, o in ipairs(all) do
        if e == "l" or e == "r" then
            if r.y < o.y + o.h + g - EPS and o.y < r.y + r.h + g - EPS then
                if e == "r" and o.x >= r.x + r.w - EPS then v = min(v, o.x - g) end
                if e == "l" and o.x + o.w <= r.x + EPS then v = max(v, o.x + o.w + g) end
            end
        elseif r.x < o.x + o.w + g - EPS and o.x < r.x + r.w + g - EPS then
            if e == "b" and o.y >= r.y + r.h - EPS then v = min(v, o.y - g) end
            if e == "t" and o.y + o.h <= r.y + EPS then v = max(v, o.y + o.h + g) end
        end
    end
    return v
end

-- The next one that way: straight ahead before aside, near before far.
function K.beside(r, all, dx, dy)
    local best, n
    for i, o in ipairs(all) do
        if o ~= r and o.a ~= r.a then
            local ahead, over
            if dx ~= 0 then
                ahead = (o.x + o.w / 2 - r.x - r.w / 2) * dx
                over = max(r.y, o.y) - min(r.y + r.h, o.y + o.h)
            else
                ahead = (o.y + o.h / 2 - r.y - r.h / 2) * dy
                over = max(r.x, o.x) - min(r.x + r.w, o.x + o.w)
            end
            local mid = dx ~= 0 and abs(o.y + o.h / 2 - r.y - r.h / 2) or abs(o.x + o.w / 2 - r.x - r.w / 2)
            -- Their sides face each other, or it is more ahead than aside.
            if ahead > 1 and (over < 0 or over < ahead) then
                local v = ahead + max(over, 0) * 3 + mid * 0.3
                if not best or v < best then best, n = v, i end
            end
        end
    end
    return n and all[n], n
end

-- Which edges of `r` are taken hold of from a point just outside it: { l, t,
-- r, b }. Near a corner (px) both.
function K.edges(r, x, y, corner)
    local above, below, before, after = y < r.y, y > r.y + r.h, x < r.x, x > r.x + r.w
    local cx = (above or below) and math.min(corner, r.w / 4) or 0
    local cy = (before or after) and math.min(corner, r.h / 4) or 0
    local e = {}
    if x < r.x + cx then e.l = true elseif x > r.x + r.w - cx then e.r = true end
    if y < r.y + cy then e.t = true elseif y > r.y + r.h - cy then e.b = true end
    return e
end

-- Is one over another, or nearer than the gap? (The state file has tenths.)
function K.over(all, g)
    for i, r in ipairs(all) do
        for j = i + 1, #all do
            if hit(r, all[j], g - 1.5) then return true end
        end
    end
    return false
end

-- Do they all hang together, each at the gap from another?
function K.whole(all, g)
    if #all < 2 then return true end
    local seen, todo, n = { [1] = true }, { 1 }, 1
    while #todo > 0 do
        local r = all[table.remove(todo)]
        for i, o in ipairs(all) do
            if not seen[i] and hit(r, o, g + 1.5) then
                seen[i], n = true, n + 1
                todo[#todo + 1] = i
            end
        end
    end
    return n == #all
end

if padshell then padshell.pack = K end
return K
