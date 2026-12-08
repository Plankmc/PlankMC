# M11c1 oracle fixtures (format in ../MOBS.md). Prefixes: c1s_ spawn, c1t_ trace, c1w_ thunder, c1p_ custom spawners, c1c_ conversions.
# 'biome <id>' sets chunks 2..9 (both axes, full height) to that biome while the fixture is built; plains otherwise.

fixture c1s_swamp
size 64 16 32
biome swamp
base grass_block
case placement 8,0,8 seeds=0,1 types=drowned,stray,bogged,parched,zombie_villager,zombified_piglin,wither_skeleton,blaze,ghast,magma_cube,piglin,piglin_brute,hoglin,zoglin,strider,silverfish,endermite,guardian,elder_guardian,shulker,phantom,pillager,vindicator,evoker,vex,ravager,illusioner,giant,sulfur_cube,camel_husk,zombie_nautilus
case spawn monster start=24,0,16 player=60,0,16 seed=0
case spawn monster start=24,0,16 player=60,0,16 seed=1
case spawn monster start=24,0,16 player=60,0,16 seed=2
case spawn monster start=24,0,16 player=60,0,16 seed=3
case spawn monster start=24,0,16 player=60,0,16 seed=4
case spawn monster start=24,0,16 player=60,0,16 seed=5
case spawn monster start=24,0,16 player=60,0,16 seed=6
case spawn monster start=24,0,16 player=60,0,16 seed=7
case spawn creature start=24,0,16 player=60,0,16 seed=100
case spawn creature start=24,0,16 player=60,0,16 seed=101
case spawn creature start=24,0,16 player=60,0,16 seed=102
end

fixture c1s_ocean
size 64 16 32
biome ocean
base sand
fill 0 0 0 63 7 31 water
case placement 8,8,8 seeds=0,1 types=drowned,stray,bogged,parched,zombie_villager,zombified_piglin,wither_skeleton,blaze,ghast,magma_cube,piglin,piglin_brute,hoglin,zoglin,strider,silverfish,endermite,guardian,elder_guardian,shulker,phantom,pillager,vindicator,evoker,vex,ravager,illusioner,giant,sulfur_cube,camel_husk,zombie_nautilus
case placement 8,4,8 seeds=0,1 types=drowned,stray,bogged,parched,zombie_villager,zombified_piglin,wither_skeleton,blaze,ghast,magma_cube,piglin,piglin_brute,hoglin,zoglin,strider,silverfish,endermite,guardian,elder_guardian,shulker,phantom,pillager,vindicator,evoker,vex,ravager,illusioner,giant,sulfur_cube,camel_husk,zombie_nautilus
case spawn monster start=24,8,16 player=60,8,16 seed=0
case spawn monster start=24,8,16 player=60,8,16 seed=1
case spawn monster start=24,8,16 player=60,8,16 seed=2
case spawn monster start=24,8,16 player=60,8,16 seed=3
case spawn monster start=24,8,16 player=60,8,16 seed=4
case spawn monster start=24,8,16 player=60,8,16 seed=5
case spawn creature start=24,8,16 player=60,8,16 seed=100
case spawn creature start=24,8,16 player=60,8,16 seed=101
case spawn creature start=24,8,16 player=60,8,16 seed=102
case spawn water_creature start=24,4,16 player=60,8,16 seed=200
case spawn water_ambient start=24,4,16 player=60,8,16 seed=300
case spawn water_creature start=24,4,16 player=60,8,16 seed=201
case spawn water_ambient start=24,4,16 player=60,8,16 seed=301
case spawn water_creature start=24,4,16 player=60,8,16 seed=202
case spawn water_ambient start=24,4,16 player=60,8,16 seed=302
case spawn monster start=24,4,16 player=60,8,16 seed=400
case spawn monster start=24,4,16 player=60,8,16 seed=401
case spawn monster start=24,4,16 player=60,8,16 seed=402
case spawn monster start=24,4,16 player=60,8,16 seed=403
case spawn monster start=24,4,16 player=60,8,16 seed=404
case spawn monster start=24,4,16 player=60,8,16 seed=405
case spawn monster start=24,4,16 player=60,8,16 seed=406
case spawn monster start=24,4,16 player=60,8,16 seed=407
end

fixture c1s_river
size 64 16 32
biome river
base sand
fill 0 0 0 63 3 31 water
case placement 8,4,8 seeds=0,1 types=drowned,stray,bogged,parched,zombie_villager,zombified_piglin,wither_skeleton,blaze,ghast,magma_cube,piglin,piglin_brute,hoglin,zoglin,strider,silverfish,endermite,guardian,elder_guardian,shulker,phantom,pillager,vindicator,evoker,vex,ravager,illusioner,giant,sulfur_cube,camel_husk,zombie_nautilus
case placement 8,2,8 seeds=0,1 types=drowned,stray,bogged,parched,zombie_villager,zombified_piglin,wither_skeleton,blaze,ghast,magma_cube,piglin,piglin_brute,hoglin,zoglin,strider,silverfish,endermite,guardian,elder_guardian,shulker,phantom,pillager,vindicator,evoker,vex,ravager,illusioner,giant,sulfur_cube,camel_husk,zombie_nautilus
case spawn monster start=24,4,16 player=60,4,16 seed=0
case spawn monster start=24,4,16 player=60,4,16 seed=1
case spawn monster start=24,4,16 player=60,4,16 seed=2
case spawn monster start=24,4,16 player=60,4,16 seed=3
case spawn monster start=24,4,16 player=60,4,16 seed=4
case spawn monster start=24,4,16 player=60,4,16 seed=5
case spawn creature start=24,4,16 player=60,4,16 seed=100
case spawn creature start=24,4,16 player=60,4,16 seed=101
case spawn creature start=24,4,16 player=60,4,16 seed=102
case spawn water_creature start=24,2,16 player=60,4,16 seed=200
case spawn water_ambient start=24,2,16 player=60,4,16 seed=300
case spawn water_creature start=24,2,16 player=60,4,16 seed=201
case spawn water_ambient start=24,2,16 player=60,4,16 seed=301
case spawn water_creature start=24,2,16 player=60,4,16 seed=202
case spawn water_ambient start=24,2,16 player=60,4,16 seed=302
case spawn monster start=24,2,16 player=60,4,16 seed=400
case spawn monster start=24,2,16 player=60,4,16 seed=401
case spawn monster start=24,2,16 player=60,4,16 seed=402
case spawn monster start=24,2,16 player=60,4,16 seed=403
case spawn monster start=24,2,16 player=60,4,16 seed=404
case spawn monster start=24,2,16 player=60,4,16 seed=405
case spawn monster start=24,2,16 player=60,4,16 seed=406
case spawn monster start=24,2,16 player=60,4,16 seed=407
end

fixture c1s_nether_wastes
size 64 16 32
biome nether_wastes
base netherrack
fill 40 0 4 56 0 28 lava
case placement 8,0,8 seeds=0,1 types=drowned,stray,bogged,parched,zombie_villager,zombified_piglin,wither_skeleton,blaze,ghast,magma_cube,piglin,piglin_brute,hoglin,zoglin,strider,silverfish,endermite,guardian,elder_guardian,shulker,phantom,pillager,vindicator,evoker,vex,ravager,illusioner,giant,sulfur_cube,camel_husk,zombie_nautilus
case placement 48,0,16 seeds=0,1 types=drowned,stray,bogged,parched,zombie_villager,zombified_piglin,wither_skeleton,blaze,ghast,magma_cube,piglin,piglin_brute,hoglin,zoglin,strider,silverfish,endermite,guardian,elder_guardian,shulker,phantom,pillager,vindicator,evoker,vex,ravager,illusioner,giant,sulfur_cube,camel_husk,zombie_nautilus
case spawn monster start=24,0,16 player=60,0,16 seed=0
case spawn monster start=24,0,16 player=60,0,16 seed=1
case spawn monster start=24,0,16 player=60,0,16 seed=2
case spawn monster start=24,0,16 player=60,0,16 seed=3
case spawn monster start=24,0,16 player=60,0,16 seed=4
case spawn monster start=24,0,16 player=60,0,16 seed=5
case spawn monster start=24,0,16 player=60,0,16 seed=6
case spawn monster start=24,0,16 player=60,0,16 seed=7
case spawn creature start=48,0,16 player=8,0,16 seed=100
case spawn creature start=48,0,16 player=8,0,16 seed=101
case spawn creature start=48,0,16 player=8,0,16 seed=102
case spawn creature start=48,0,16 player=8,0,16 seed=103
end

fixture c1s_crimson_forest
size 64 16 32
biome crimson_forest
base crimson_nylium
fill 40 0 4 56 0 28 lava
case placement 8,0,8 seeds=0,1 types=drowned,stray,bogged,parched,zombie_villager,zombified_piglin,wither_skeleton,blaze,ghast,magma_cube,piglin,piglin_brute,hoglin,zoglin,strider,silverfish,endermite,guardian,elder_guardian,shulker,phantom,pillager,vindicator,evoker,vex,ravager,illusioner,giant,sulfur_cube,camel_husk,zombie_nautilus
case placement 48,0,16 seeds=0,1 types=drowned,stray,bogged,parched,zombie_villager,zombified_piglin,wither_skeleton,blaze,ghast,magma_cube,piglin,piglin_brute,hoglin,zoglin,strider,silverfish,endermite,guardian,elder_guardian,shulker,phantom,pillager,vindicator,evoker,vex,ravager,illusioner,giant,sulfur_cube,camel_husk,zombie_nautilus
case spawn monster start=24,0,16 player=60,0,16 seed=0
case spawn monster start=24,0,16 player=60,0,16 seed=1
case spawn monster start=24,0,16 player=60,0,16 seed=2
case spawn monster start=24,0,16 player=60,0,16 seed=3
case spawn monster start=24,0,16 player=60,0,16 seed=4
case spawn monster start=24,0,16 player=60,0,16 seed=5
case spawn monster start=24,0,16 player=60,0,16 seed=6
case spawn monster start=24,0,16 player=60,0,16 seed=7
case spawn creature start=48,0,16 player=8,0,16 seed=100
case spawn creature start=48,0,16 player=8,0,16 seed=101
case spawn creature start=48,0,16 player=8,0,16 seed=102
case spawn creature start=48,0,16 player=8,0,16 seed=103
end

fixture c1s_warped_forest
size 64 16 32
biome warped_forest
base warped_nylium
fill 40 0 4 56 0 28 lava
case placement 8,0,8 seeds=0,1 types=drowned,stray,bogged,parched,zombie_villager,zombified_piglin,wither_skeleton,blaze,ghast,magma_cube,piglin,piglin_brute,hoglin,zoglin,strider,silverfish,endermite,guardian,elder_guardian,shulker,phantom,pillager,vindicator,evoker,vex,ravager,illusioner,giant,sulfur_cube,camel_husk,zombie_nautilus
case placement 48,0,16 seeds=0,1 types=drowned,stray,bogged,parched,zombie_villager,zombified_piglin,wither_skeleton,blaze,ghast,magma_cube,piglin,piglin_brute,hoglin,zoglin,strider,silverfish,endermite,guardian,elder_guardian,shulker,phantom,pillager,vindicator,evoker,vex,ravager,illusioner,giant,sulfur_cube,camel_husk,zombie_nautilus
case spawn monster start=24,0,16 player=60,0,16 seed=0
case spawn monster start=24,0,16 player=60,0,16 seed=1
case spawn monster start=24,0,16 player=60,0,16 seed=2
case spawn monster start=24,0,16 player=60,0,16 seed=3
case spawn monster start=24,0,16 player=60,0,16 seed=4
case spawn monster start=24,0,16 player=60,0,16 seed=5
case spawn monster start=24,0,16 player=60,0,16 seed=6
case spawn monster start=24,0,16 player=60,0,16 seed=7
case spawn creature start=48,0,16 player=8,0,16 seed=100
case spawn creature start=48,0,16 player=8,0,16 seed=101
case spawn creature start=48,0,16 player=8,0,16 seed=102
case spawn creature start=48,0,16 player=8,0,16 seed=103
end

fixture c1s_soul_sand_valley
size 64 16 32
biome soul_sand_valley
base soul_sand
fill 40 0 4 56 0 28 lava
case placement 8,0,8 seeds=0,1 types=drowned,stray,bogged,parched,zombie_villager,zombified_piglin,wither_skeleton,blaze,ghast,magma_cube,piglin,piglin_brute,hoglin,zoglin,strider,silverfish,endermite,guardian,elder_guardian,shulker,phantom,pillager,vindicator,evoker,vex,ravager,illusioner,giant,sulfur_cube,camel_husk,zombie_nautilus
case placement 48,0,16 seeds=0,1 types=drowned,stray,bogged,parched,zombie_villager,zombified_piglin,wither_skeleton,blaze,ghast,magma_cube,piglin,piglin_brute,hoglin,zoglin,strider,silverfish,endermite,guardian,elder_guardian,shulker,phantom,pillager,vindicator,evoker,vex,ravager,illusioner,giant,sulfur_cube,camel_husk,zombie_nautilus
case spawn monster start=24,0,16 player=60,0,16 seed=0
case spawn monster start=24,0,16 player=60,0,16 seed=1
case spawn monster start=24,0,16 player=60,0,16 seed=2
case spawn monster start=24,0,16 player=60,0,16 seed=3
case spawn monster start=24,0,16 player=60,0,16 seed=4
case spawn monster start=24,0,16 player=60,0,16 seed=5
case spawn monster start=24,0,16 player=60,0,16 seed=6
case spawn monster start=24,0,16 player=60,0,16 seed=7
case spawn creature start=48,0,16 player=8,0,16 seed=100
case spawn creature start=48,0,16 player=8,0,16 seed=101
case spawn creature start=48,0,16 player=8,0,16 seed=102
case spawn creature start=48,0,16 player=8,0,16 seed=103
end

fixture c1s_basalt_deltas
size 64 16 32
biome basalt_deltas
base basalt
fill 40 0 4 56 0 28 lava
case placement 8,0,8 seeds=0,1 types=drowned,stray,bogged,parched,zombie_villager,zombified_piglin,wither_skeleton,blaze,ghast,magma_cube,piglin,piglin_brute,hoglin,zoglin,strider,silverfish,endermite,guardian,elder_guardian,shulker,phantom,pillager,vindicator,evoker,vex,ravager,illusioner,giant,sulfur_cube,camel_husk,zombie_nautilus
case placement 48,0,16 seeds=0,1 types=drowned,stray,bogged,parched,zombie_villager,zombified_piglin,wither_skeleton,blaze,ghast,magma_cube,piglin,piglin_brute,hoglin,zoglin,strider,silverfish,endermite,guardian,elder_guardian,shulker,phantom,pillager,vindicator,evoker,vex,ravager,illusioner,giant,sulfur_cube,camel_husk,zombie_nautilus
case spawn monster start=24,0,16 player=60,0,16 seed=0
case spawn monster start=24,0,16 player=60,0,16 seed=1
case spawn monster start=24,0,16 player=60,0,16 seed=2
case spawn monster start=24,0,16 player=60,0,16 seed=3
case spawn monster start=24,0,16 player=60,0,16 seed=4
case spawn monster start=24,0,16 player=60,0,16 seed=5
case spawn monster start=24,0,16 player=60,0,16 seed=6
case spawn monster start=24,0,16 player=60,0,16 seed=7
case spawn creature start=48,0,16 player=8,0,16 seed=100
case spawn creature start=48,0,16 player=8,0,16 seed=101
case spawn creature start=48,0,16 player=8,0,16 seed=102
case spawn creature start=48,0,16 player=8,0,16 seed=103
end

fixture c1s_sulfur_caves
size 64 16 32
biome sulfur_caves
base stone
case placement 8,0,8 seeds=0,1 types=drowned,stray,bogged,parched,zombie_villager,zombified_piglin,wither_skeleton,blaze,ghast,magma_cube,piglin,piglin_brute,hoglin,zoglin,strider,silverfish,endermite,guardian,elder_guardian,shulker,phantom,pillager,vindicator,evoker,vex,ravager,illusioner,giant,sulfur_cube,camel_husk,zombie_nautilus
case spawn monster start=24,0,16 player=60,0,16 seed=0
case spawn monster start=24,0,16 player=60,0,16 seed=1
case spawn monster start=24,0,16 player=60,0,16 seed=2
case spawn monster start=24,0,16 player=60,0,16 seed=3
case spawn monster start=24,0,16 player=60,0,16 seed=4
case spawn monster start=24,0,16 player=60,0,16 seed=5
case spawn monster start=24,0,16 player=60,0,16 seed=6
case spawn monster start=24,0,16 player=60,0,16 seed=7
case spawn creature start=24,0,16 player=60,0,16 seed=100
case spawn creature start=24,0,16 player=60,0,16 seed=101
case spawn creature start=24,0,16 player=60,0,16 seed=102
end

fixture c1s_desert
size 64 16 32
biome desert
base sand
case placement 8,0,8 seeds=0,1 types=drowned,stray,bogged,parched,zombie_villager,zombified_piglin,wither_skeleton,blaze,ghast,magma_cube,piglin,piglin_brute,hoglin,zoglin,strider,silverfish,endermite,guardian,elder_guardian,shulker,phantom,pillager,vindicator,evoker,vex,ravager,illusioner,giant,sulfur_cube,camel_husk,zombie_nautilus
case spawn monster start=24,0,16 player=60,0,16 seed=0
case spawn monster start=24,0,16 player=60,0,16 seed=1
case spawn monster start=24,0,16 player=60,0,16 seed=2
case spawn monster start=24,0,16 player=60,0,16 seed=3
case spawn monster start=24,0,16 player=60,0,16 seed=4
case spawn monster start=24,0,16 player=60,0,16 seed=5
case spawn creature start=24,0,16 player=60,0,16 seed=100
case spawn creature start=24,0,16 player=60,0,16 seed=101
case spawn creature start=24,0,16 player=60,0,16 seed=102
end

fixture c1s_snowy_plains
size 64 16 32
biome snowy_plains
base snow_block
case placement 8,0,8 seeds=0,1 types=drowned,stray,bogged,parched,zombie_villager,zombified_piglin,wither_skeleton,blaze,ghast,magma_cube,piglin,piglin_brute,hoglin,zoglin,strider,silverfish,endermite,guardian,elder_guardian,shulker,phantom,pillager,vindicator,evoker,vex,ravager,illusioner,giant,sulfur_cube,camel_husk,zombie_nautilus
case spawn monster start=24,0,16 player=60,0,16 seed=0
case spawn monster start=24,0,16 player=60,0,16 seed=1
case spawn monster start=24,0,16 player=60,0,16 seed=2
case spawn monster start=24,0,16 player=60,0,16 seed=3
case spawn monster start=24,0,16 player=60,0,16 seed=4
case spawn monster start=24,0,16 player=60,0,16 seed=5
case spawn creature start=24,0,16 player=60,0,16 seed=100
case spawn creature start=24,0,16 player=60,0,16 seed=101
case spawn creature start=24,0,16 player=60,0,16 seed=102
end

fixture c1t_flat
size 24 12 24
base stone
case trace blaze 3,0,3 ticks=80 seed=101 target=villager@12,0,12
case trace ghast 12,4,12 ticks=80 seed=102
case trace vindicator 3,0,3 ticks=80 seed=103 target=villager@12,0,12
case trace hoglin 10,0,10 ticks=120 seed=104 sseed=104
case trace piglin 10,0,10 ticks=120 seed=105 sseed=105
case trace phantom 12,6,12 ticks=80 seed=106
case trace shulker 12,0,12 ticks=120 seed=107
end

fixture c1t_water
size 24 12 24
base stone
fill 0 0 0 23 4 23 water
case trace drowned 6,0,6 ticks=80 seed=108 target=villager@14,0,14
case trace guardian 6,1,6 ticks=100 seed=109 target=villager@14,1,14
end

fixture c1w_plain
size 16 4 16
base stone
case thunder chunk=4,4 seeds=0,1 scan=6 trapscan=2
case thunder chunk=4,4 scan=4 trapscan=2 diff=hard
end

fixture c1w_rod
size 16 4 16
base stone
set 8 0 8 lightning_rod
case thunder chunk=4,4 scan=4 trapscan=1
end

fixture c1w_rod_covered
size 16 4 16
base stone
set 8 0 8 lightning_rod
set 8 1 8 stone
case thunder chunk=4,4 scan=4 trapscan=1
end

fixture c1w_mobs
size 16 4 16
base stone
case thunder chunk=4,4 scan=4 trapscan=1 mobs=cow@2,0,2;cow@7,0,2;cow@12,0,2;cow@2,0,7;cow@7,0,7;cow@12,0,7;cow@2,0,12;cow@7,0,12;cow@12,0,12
end

# Custom spawners: no base; players stand on the flat level's terrain (grass_block top at world y -61, fixture -125).
fixture c1p_terrain
size 16 4 16
base none
case phantom seed=0 players=8,-124,8:200000
case phantom seed=1 players=8,-124,8:200000
case phantom seed=2 players=8,-124,8:200000
case phantom seed=3 players=8,-124,8:200000
case phantom seed=4 players=8,-124,8:200000
case phantom seed=5 players=8,-124,8:200000
case phantom seed=6 players=8,-124,8:200000
case phantom seed=7 players=8,-124,8:200000
case phantom seed=8 diff=hard players=8,-124,8:200000;40,-124,8:500000
case phantom seed=9 diff=hard players=8,-124,8:200000;40,-124,8:500000
case phantom seed=10 diff=hard players=8,-124,8:200000;40,-124,8:500000
case phantom seed=11 diff=hard players=8,-124,8:200000;40,-124,8:500000
case phantom seed=12 players=8,-124,8:1000
case phantom seed=13 ticks=3 players=8,-124,8:200000
case phantom seed=14 time=6000 players=8,-124,8:200000
case patrol seed=0 players=8,-124,8
case patrol seed=1 players=8,-124,8
case patrol seed=2 players=8,-124,8
case patrol seed=3 players=8,-124,8
case patrol seed=4 players=8,-124,8
case patrol seed=5 players=8,-124,8
case patrol seed=6 players=8,-124,8
case patrol seed=7 players=8,-124,8
case patrol seed=8 players=8,-124,8
case patrol seed=9 players=8,-124,8
case patrol seed=10 players=8,-124,8
case patrol seed=11 players=8,-124,8
case patrol seed=12 players=8,-124,8
case patrol seed=13 players=8,-124,8
case patrol seed=14 players=8,-124,8
case patrol seed=15 players=8,-124,8
case patrol seed=16 players=8,-124,8
case patrol seed=17 players=8,-124,8
case patrol seed=18 players=8,-124,8
case patrol seed=19 players=8,-124,8
case patrol seed=20 diff=hard players=8,-124,8;40,-124,8
case patrol seed=21 diff=hard players=8,-124,8;40,-124,8
case patrol seed=22 diff=hard players=8,-124,8;40,-124,8
case patrol seed=23 time=54000 players=8,-124,8
case patrol seed=24 time=138000 players=8,-124,8
case patrol seed=25 ticks=3 players=8,-124,8
end

fixture c1c_flat
size 16 4 16
base stone
case convert zombie_drowned 8,0,8 seeds=0,1,2,3,4,5
case convert skeleton_stray 8,0,8 seeds=0,1,2,3,4,5
case convert pig_zombified 8,0,8 seeds=0,1,2,3,4,5
case convert piglin_zombified 8,0,8 seeds=0,1,2,3,4,5
case convert hoglin_zoglin 8,0,8 seeds=0,1,2,3,4,5
end
