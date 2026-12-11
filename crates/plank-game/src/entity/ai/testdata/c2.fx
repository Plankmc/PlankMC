# M11c2 oracle fixtures (format in ../MOBS.md). Prefixes: c2s_ spawn, c2t_ trace.
# 'biome <id>' sets chunks 2..9 (both axes, full height) to that biome while the fixture is built; plains otherwise.
# Kinds: ender_dragon, wither, breeze, creaking, warden.

fixture c2s_deep_dark
size 64 16 32
biome deep_dark
base stone
case placement 8,0,8 seeds=0,1 types=ender_dragon,wither,breeze,creaking,warden
case placement 8,4,8 seeds=0,1 types=ender_dragon,wither,breeze,creaking,warden
case spawn monster start=24,0,16 player=60,0,16 seed=0
case spawn monster start=24,0,16 player=60,0,16 seed=1
case spawn monster start=24,0,16 player=60,0,16 seed=2
case spawn monster start=24,0,16 player=60,0,16 seed=3
end

fixture c2s_pale_garden
size 64 16 32
biome pale_garden
base pale_moss_block
case placement 8,0,8 seeds=0,1 types=ender_dragon,wither,breeze,creaking,warden
case placement 8,4,8 seeds=0,1 types=ender_dragon,wither,breeze,creaking,warden
case spawn monster start=24,0,16 player=60,0,16 seed=0
case spawn monster start=24,0,16 player=60,0,16 seed=1
case spawn monster start=24,0,16 player=60,0,16 seed=2
case spawn monster start=24,0,16 player=60,0,16 seed=3
end

fixture c2s_the_end
size 64 16 32
biome the_end
base end_stone
case placement 8,0,8 seeds=0,1 types=ender_dragon,wither,breeze,creaking,warden
case placement 8,4,8 seeds=0,1 types=ender_dragon,wither,breeze,creaking,warden
case spawn monster start=24,0,16 player=60,0,16 seed=0
case spawn monster start=24,0,16 player=60,0,16 seed=1
case spawn monster start=24,0,16 player=60,0,16 seed=2
case spawn monster start=24,0,16 player=60,0,16 seed=3
end

fixture c2s_soul_sand_valley
size 64 16 32
biome soul_sand_valley
base soul_sand
fill 40 0 4 56 0 28 lava
case placement 8,0,8 seeds=0,1 types=ender_dragon,wither,breeze,creaking,warden
case placement 48,0,16 seeds=0,1 types=ender_dragon,wither,breeze,creaking,warden
end

fixture c2t_flat
size 32 16 32
base stone
case trace breeze 10,0,10 ticks=120 seed=201 sseed=201
case trace warden 10,0,10 ticks=120 seed=202 sseed=202 target=villager@18,0,10 event=entity_action@18,0,10
case trace wither 14,2,14 ticks=240 seed=203 invul
case trace ender_dragon 12,6,12 ticks=400 seed=204 phase=holding
end

fixture c2t_watch
size 24 12 24
base stone
case trace creaking 10,0,10 ticks=60 seed=205 sseed=205 player=10,0,4 pyaw=0 ppitch=10
case trace creaking 10,0,10 ticks=60 seed=206 sseed=206 player=10,0,4 pyaw=180 ppitch=0
end
