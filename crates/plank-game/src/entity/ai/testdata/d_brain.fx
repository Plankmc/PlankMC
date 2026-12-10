fixture dt_brain
size 32 12 32
base stone
set 10 0 10 poppy
set 12 0 10 poppy
set 14 0 10 dandelion
case trace allay 12,3,12 ticks=120 seed=223 sseed=223
case trace sniffer 20,0,16 ticks=200 seed=224 sseed=224
case trace happy_ghast 24,4,8 ticks=120 seed=225 sseed=225
case trace frog 6,0,6 ticks=120 seed=226 sseed=226
case canuse bee 10,1,12 seed=321 sseed=321
case canuse sniffer 20,0,16 seed=322 sseed=322
case canuse allay 12,3,12 seed=323 sseed=323
case canuse copper_golem 8,0,8 seed=324 sseed=324
case canuse happy_ghast 24,4,8 seed=325 sseed=325
end

fixture dt_water
size 24 12 24
base sand
fill 0 0 0 23 6 23 water
case trace dolphin 6,2,6 ticks=120 seed=231 sseed=231
case trace nautilus 10,2,10 ticks=120 seed=232 sseed=232
case trace axolotl 14,2,14 ticks=120 seed=233 sseed=233
case trace tadpole 6,4,14 ticks=120 seed=234 sseed=234
case trace turtle 14,1,6 ticks=120 seed=235 sseed=235
case trace frog 4,1,4 ticks=120 seed=236 sseed=236
case canuse dolphin 6,2,6 seed=331 sseed=331
case canuse nautilus 10,2,10 seed=332 sseed=332
case canuse axolotl 14,2,14 seed=333 sseed=333
case canuse turtle 14,1,6 seed=334 sseed=334
end