import java.util.ArrayList;
import java.util.List;
import java.util.function.Predicate;

import net.minecraft.core.RegistryAccess;
import net.minecraft.server.level.ServerLevel;
import net.minecraft.util.RandomSource;
import net.minecraft.world.entity.Entity;
import net.minecraft.world.flag.FeatureFlagSet;
import net.minecraft.world.flag.FeatureFlags;
import net.minecraft.world.level.entity.EntityTypeTest;
import net.minecraft.world.level.gamerules.GameRules;
import net.minecraft.world.phys.AABB;

/**
 * The server level the probe fills in, for 26.3: allocated without running a constructor
 * ({@link DataProbe#allocate}), it answers the few questions entity constructors and block drops
 * ask (entity ids, its random, registries, enabled features, game rules) and records the entities
 * added to it. Anything else fails, and the probe reports what could not be read.
 *
 * <p>This file exists once per supported version, because {@code ServerLevel}'s constructor
 * differs between them; {@code xtask/src/probe.rs} stages the matching one next to
 * {@code DataProbe.java}. Its 26.3 constructor takes the debug flag, the biome zoom seed, the
 * custom spawners and the tick flag.
 */
final class ProbeLevel extends ServerLevel {
  @SuppressWarnings("unused") // Never called: instances come from `allocate`.
  private ProbeLevel() {
    super(null, null, null, null, null, null, false, 0L, null, false);
  }

  @Override public int getNextEntityId() { return ++DataProbe.nextEntityId; }
  @Override public RandomSource getRandom() { return DataProbe.LEVEL_RANDOM; }
  @Override public RegistryAccess registryAccess() { return DataProbe.FULL_REGISTRIES; }
  @Override public FeatureFlagSet enabledFeatures() { return FeatureFlags.REGISTRY.allFlags(); }
  @Override public GameRules getGameRules() {
    DataProbe.gameRulesAsked = true;
    return DataProbe.GAME_RULES;
  }
  @Override public boolean noCollision(Entity entity, AABB box, boolean alwaysCollideWithFluids) {
    return true;
  }
  @Override public boolean addFreshEntity(Entity entity) {
    DataProbe.ADDED.add(entity);
    return true;
  }
  @Override public <T extends Entity> List<T> getEntities(
      EntityTypeTest<Entity, T> type, AABB box, Predicate<? super T> selector) {
    return new ArrayList<>();
  }
  @Override public List<Entity> getEntities(Entity except, AABB box, Predicate<? super Entity> selector) {
    return new ArrayList<>();
  }
}
