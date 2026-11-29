//! `FlyingPathNavigation` (M11a design §5 NV, P7): the fly evaluator; it always updates its
//! path (mobs never ride yet), measures the mob at its feet, advances when the mob stands in
//! the next node's block while it cannot update, walks to the node's raw height, and takes a
//! block with a full top face as a stable destination. Its fluid-blocked corner ray is a
//! collider ray here. The bodies live in [`super::PathNavigation`].
