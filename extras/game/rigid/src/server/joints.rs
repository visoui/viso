//! The joints: a `Joint` entity becomes a Box3D joint between its bodies'
//! Box3D bodies, made again when it changes or when Box3D dropped it with a
//! body remade, and destroyed when the entity goes.

use viso_box3d::body::{body_get_transform, body_get_type, create_body};
use viso_box3d::id::{BodyId, JointId};
use viso_box3d::joint::{
    create_distance_joint, create_motor_joint, create_prismatic_joint, create_revolute_joint,
    create_spherical_joint, create_weld_joint, create_wheel_joint, default_distance_joint_def,
    default_motor_joint_def, default_prismatic_joint_def, default_revolute_joint_def,
    default_spherical_joint_def, default_weld_joint_def, default_wheel_joint_def, destroy_joint,
};
use viso_box3d::math_functions::{
    self as b3, Matrix3, Transform as Frame, conjugate, cross, dot, inv_rotate_vector, length,
    make_quat_from_matrix, mul_quat, normalize,
};
use viso_box3d::physics_world::{body_is_valid, joint_is_valid};
use viso_box3d::types::{BodyType, JointDef, default_body_def};
use viso_game::storage::Store;
use viso_game::{EntityId, Joint, JointKind, NOBODY};

use super::{Rigid, STATIC};
use crate::convert::{arr, v3};

/// What the server knows of one joint entity: the Box3D joint, `None`
/// while one of its bodies has none, and the component as last read.
#[derive(Debug, Clone)]
pub(crate) struct JointEntry {
    pub(crate) id: EntityId,
    pub(crate) joint: Option<JointId>,
    pub(crate) bits: [u32; JOINT_BITS],
}

pub(crate) const JOINT_BITS: usize = 19;

fn bits_of(j: &Joint) -> [u32; JOINT_BITS] {
    [
        j.a.index(),
        j.a.generation(),
        j.b.index(),
        j.b.generation(),
        u32::from(j.kind),
        j.anchor.x.to_bits(),
        j.anchor.y.to_bits(),
        j.anchor.z.to_bits(),
        u32::from(j.placed),
        j.axis.x.to_bits(),
        j.axis.y.to_bits(),
        j.axis.z.to_bits(),
        u32::from(j.limit),
        j.lower.to_bits(),
        j.upper.to_bits(),
        j.speed.to_bits(),
        j.force.to_bits(),
        j.hertz.to_bits(),
        j.damping.to_bits(),
    ]
}

fn joint_of(bits: &[u32; JOINT_BITS]) -> Joint {
    let f = |i: usize| f32::from_bits(bits[i]);
    let v = |i: usize| viso_math::Vec3::new(f(i), f(i + 1), f(i + 2));
    Joint {
        a: EntityId::new(bits[0], bits[1]),
        b: EntityId::new(bits[2], bits[3]),
        kind: bits[4] as u16,
        anchor: v(5),
        placed: bits[8] != 0,
        axis: v(9),
        limit: bits[12] != 0,
        lower: f(13),
        upper: f(14),
        speed: f(15),
        force: f(16),
        hertz: f(17),
        damping: f(18),
    }
}

/// The rotation whose z is `axis` and whose x is as near up as it can be:
/// a hinge's and a wheel's frame, whose suspension is its x.
fn frame_about(axis: [f32; 3]) -> b3::Quat {
    let mut z = v3(axis);
    let l = length(z);
    if l.is_nan() || l <= 1e-6 {
        z = v3([0.0, 1.0, 0.0]);
    }
    let z = normalize(z);
    let up = if z.y.abs() < 0.99 {
        v3([0.0, 1.0, 0.0])
    } else {
        v3([1.0, 0.0, 0.0])
    };
    let d = dot(up, z);
    let x = normalize(v3([up.x - d * z.x, up.y - d * z.y, up.z - d * z.z]));
    let y = cross(z, x);
    make_quat_from_matrix(&Matrix3 {
        cx: x,
        cy: y,
        cz: z,
    })
}

/// The rotation whose x is `axis`: a slider's frame.
fn frame_along(axis: [f32; 3]) -> b3::Quat {
    // x = axis: the frame about it, turned a quarter about y.
    let about = frame_about(axis);
    let quarter = b3::Quat {
        v: v3([0.0, -core::f32::consts::FRAC_1_SQRT_2, 0.0]),
        s: core::f32::consts::FRAC_1_SQRT_2,
    };
    mul_quat(about, quarter)
}

impl Rigid {
    /// The static body a joint to the world (`NOBODY`) holds to.
    fn anchor_body(&mut self) -> BodyId {
        if let Some(body) = self.anchor
            && body_is_valid(&self.world, body)
        {
            return body;
        }
        let mut def = default_body_def();
        def.user_data = STATIC;
        let body = create_body(&mut self.world, &def);
        self.anchor = Some(body);
        body
    }

    fn joint_body(&mut self, id: EntityId) -> Option<BodyId> {
        // No entity: `NOBODY`, or what a command makes of it.
        if id == NOBODY || id.index() == u32::MAX {
            return Some(self.anchor_body());
        }
        self.entry(id).map(|e| e.body)
    }

    /// Makes the Box3D joint `j` asks for, if both its bodies have one.
    fn make_joint(&mut self, j: &Joint) -> Option<JointId> {
        let mut a = self.joint_body(j.a)?;
        let mut b = self.joint_body(j.b)?;
        if a == b {
            return None;
        }
        // Box3D moves a joint's second body: a static one goes first, and
        // the joint measures the moving body against it.
        if body_get_type(&self.world, b) == BodyType::Static {
            core::mem::swap(&mut a, &mut b);
        }
        let (xa, xb) = (
            body_get_transform(&self.world, a),
            body_get_transform(&self.world, b),
        );
        let local = |x: b3::WorldTransform, p: [f32; 3], q: b3::Quat| Frame {
            p: inv_rotate_vector(x.q, b3::sub(v3(p), x.p)),
            q: mul_quat(conjugate(x.q), q),
        };
        let axis = j.axis.to_array();
        let at = if j.placed {
            j.anchor.to_array()
        } else if j.b.index() == u32::MAX {
            // Pinned to the world: at its body's centre, which is now `b`.
            arr(xb.p)
        } else {
            core::array::from_fn(|k| 0.5 * (arr(xa.p)[k] + arr(xb.p)[k]))
        };
        let kind = JointKind::from_index(i64::from(j.kind)).unwrap_or(JointKind::Weld);
        let q = match kind {
            JointKind::Slider => frame_along(axis),
            _ => frame_about(axis),
        };
        let joined = |base: &mut JointDef, frame_a: Frame, frame_b: Frame| {
            base.body_id_a = a;
            base.body_id_b = b;
            base.local_frame_a = frame_a;
            base.local_frame_b = frame_b;
        };
        let (fa, fb) = (local(xa, at, q), local(xb, at, q));
        let rad = |d: f32| d.to_radians();
        let motor = j.force > 0.0;
        let spring = j.hertz > 0.0;
        let world = &mut self.world;
        let id = match kind {
            JointKind::Hinge => {
                let mut def = default_revolute_joint_def();
                joined(&mut def.base, fa, fb);
                def.enable_limit = j.limit;
                def.lower_angle = rad(j.lower);
                def.upper_angle = rad(j.upper);
                def.enable_motor = motor;
                def.motor_speed = rad(j.speed);
                def.max_motor_torque = j.force;
                def.enable_spring = spring;
                def.hertz = j.hertz;
                def.damping_ratio = j.damping;
                create_revolute_joint(world, &def)
            }
            JointKind::Ball => {
                let mut def = default_spherical_joint_def();
                joined(&mut def.base, fa, fb);
                def.enable_cone_limit = j.limit;
                def.cone_angle = rad(j.upper);
                def.enable_motor = motor;
                def.max_motor_torque = j.force;
                def.motor_velocity = v3(axis.map(|v| v * rad(j.speed)));
                def.enable_spring = spring;
                def.hertz = j.hertz;
                def.damping_ratio = j.damping;
                create_spherical_joint(world, &def)
            }
            JointKind::Distance => {
                // Between the bodies' centres, as far apart as they are.
                let mut def = default_distance_joint_def();
                joined(
                    &mut def.base,
                    local(xa, arr(xa.p), xa.q),
                    local(xb, arr(xb.p), xb.q),
                );
                def.length = length(b3::sub(xb.p, xa.p));
                def.enable_limit = j.limit;
                def.min_length = j.lower;
                def.max_length = j.upper;
                def.enable_motor = motor;
                def.motor_speed = j.speed;
                def.max_motor_force = j.force;
                def.enable_spring = spring;
                def.hertz = j.hertz;
                def.damping_ratio = j.damping;
                create_distance_joint(world, &def)
            }
            JointKind::Weld => {
                let mut def = default_weld_joint_def();
                joined(&mut def.base, fa, fb);
                def.linear_hertz = j.hertz;
                def.angular_hertz = j.hertz;
                def.linear_damping_ratio = j.damping;
                def.angular_damping_ratio = j.damping;
                create_weld_joint(world, &def)
            }
            JointKind::Slider => {
                let mut def = default_prismatic_joint_def();
                joined(&mut def.base, fa, fb);
                def.enable_limit = j.limit;
                def.lower_translation = j.lower;
                def.upper_translation = j.upper;
                def.enable_motor = motor;
                def.motor_speed = j.speed;
                def.max_motor_force = j.force;
                def.enable_spring = spring;
                def.hertz = j.hertz;
                def.damping_ratio = j.damping;
                create_prismatic_joint(world, &def)
            }
            JointKind::Wheel => {
                let mut def = default_wheel_joint_def();
                joined(&mut def.base, fa, fb);
                def.enable_suspension_spring = spring;
                def.suspension_hertz = j.hertz;
                def.suspension_damping_ratio = j.damping;
                def.enable_suspension_limit = j.limit;
                def.lower_suspension_limit = j.lower;
                def.upper_suspension_limit = j.upper;
                def.enable_spin_motor = motor;
                def.spin_speed = rad(j.speed);
                def.max_spin_torque = j.force;
                create_wheel_joint(world, &def)
            }
            JointKind::Motor => {
                let mut def = default_motor_joint_def();
                joined(&mut def.base, fa, fb);
                def.angular_velocity = v3(axis.map(|v| v * rad(j.speed)));
                def.max_velocity_torque = j.force;
                def.max_velocity_force = j.force;
                create_motor_joint(world, &def)
            }
        };
        Some(id)
    }

    fn drop_joint(&mut self, joint: Option<JointId>) {
        if let Some(joint) = joint
            && joint_is_valid(&self.world, joint)
        {
            destroy_joint(&mut self.world, joint, true);
        }
    }

    /// Reads the joint entities' pages stamped since the last sync, and
    /// makes again the joints whose bodies were remade or come to be.
    pub(super) fn read_joints(&mut self, store: &Store, since: Option<viso_game::storage::Stamp>) {
        let Some(component) = store.component::<Joint>() else {
            return;
        };
        let newer = |s: Option<viso_game::storage::Stamp>| {
            since.is_none_or(|since| s.is_some_and(|s| s > since))
        };
        let mut structural = since.is_none();
        let tables: Vec<_> = store.matching(&[component], &[]).collect();
        let mut rows = 0;
        for &t in &tables {
            let table = store.table(t);
            for p in 0..table.pages() {
                rows += table.entities(p).len();
                let rows = newer(Some(table.rows_stamp(p)));
                if !rows && !newer(table.stamp(component, p)) {
                    continue;
                }
                structural |= rows;
                let joints = table.column::<Joint>(p).unwrap_or_default();
                for (r, &id) in table.entities(p).iter().enumerate() {
                    self.put_joint(id, &joints[r]);
                }
            }
        }
        // A table emptied keeps no page to stamp: the count tells.
        structural |= rows != self.joint_live.len();
        if structural {
            let mut i = 0;
            while i < self.joint_live.len() {
                let index = self.joint_live[i] as usize;
                let gone = self.joints[index]
                    .as_ref()
                    .is_none_or(|e| !store.contains(e.id) || !store.has::<Joint>(e.id));
                if gone {
                    if let Some(e) = self.joints[index].take() {
                        self.drop_joint(e.joint);
                    }
                    self.joint_live.swap_remove(i);
                } else {
                    i += 1;
                }
            }
        }
        // A body remade or gone took its joints with it; a body made may
        // complete one.
        if core::mem::take(&mut self.joints_stale) {
            for i in 0..self.joint_live.len() {
                let index = self.joint_live[i] as usize;
                let Some(e) = self.joints[index].as_ref() else {
                    continue;
                };
                if e.joint.is_some_and(|j| joint_is_valid(&self.world, j)) {
                    continue;
                }
                let joint = joint_of(&e.bits);
                let made = self.make_joint(&joint);
                if let Some(e) = self.joints[index].as_mut() {
                    e.joint = made;
                }
            }
        }
    }

    fn put_joint(&mut self, id: EntityId, j: &Joint) {
        let index = id.index() as usize;
        if index >= self.joints.len() {
            self.joints.resize(index + 1, None);
        }
        let bits = bits_of(j);
        if let Some(e) = &self.joints[index]
            && e.id == id
            && e.bits == bits
        {
            return;
        }
        match self.joints[index].take() {
            Some(e) => self.drop_joint(e.joint),
            None => self.joint_live.push(index as u32),
        }
        let joint = self.make_joint(j);
        self.joints[index] = Some(JointEntry { id, joint, bits });
    }
}
