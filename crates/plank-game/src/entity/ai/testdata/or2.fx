# M11c2 OR2 system oracle fixtures (format in ../MOBS.md; case options in SystemGolden.java).
# Fixture coordinates map to world (64+x, 64+y, 64+z). Prefixes: c2v_ vibration, c2k_ sculk,
# c2w_ warden anger, c2f_ fight.

fixture c2v_field
size 32 12 32
base stone
set 4 0 4 sculk_sensor
set 10 0 4 calibrated_sculk_sensor[facing=north]
set 10 0 5 redstone_block
set 6 0 8 sculk_shrieker[can_summon=true]
set 7 0 4 white_wool
set 7 1 4 white_wool
case vib ticks=240 lseed=701 mobs=villager@8,0,6;zombie@10,0,6 event2=step@4,0,5 event42=step@2,0,4 event82=explode@9,0,7 event122=entity_die@10,0,7 source122=zombie event162=block_destroy@4,0,4 event202=entity_action@5,0,4 source202=villager
end

fixture c2k_spread
size 24 12 24
base stone
set 8 0 8 sculk_catalyst
set 8 0 9 sculk
set 8 0 7 sculk
set 9 0 8 sculk
set 7 0 8 sculk
case sculk ticks=120 lseed=702 mob=zombie@12,0,12
end

fixture c2w_anger
size 24 12 24
base stone
case anger ticks=400 step=20 mobs=warden@8,0,4;villager@8,0,8;zombie@4,0,8 inc=0:villager:35;0:zombie:100;0:villager:20;100:villager:150 clear=300:villager
end

fixture c2f_arena
size 16 8 16
base stone
case fight seed=1
end
