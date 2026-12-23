use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant},
};

const LIVE_FOR: Duration = Duration::from_millis(150);
const FULL_RESTITUTION_SPEED: f64 = 1000.0;
const CONTACT_EPSILON: f64 = 1e-6;

type Vector = [f64; 2];

// Coordinates and velocities are in physical pixels, with x at index 0 and y at index 1.
#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContactFrame {
    previous: [f64; 2],
    position: [f64; 2],
    size: [f64; 2],
    velocity: [f64; 2],
    incoming_velocity: [f64; 2],
    min: [f64; 2],
    max: [f64; 2],
    scale: f64,
    seconds: f64,
}

#[derive(Deserialize)]
pub struct ContactPeer {
    label: String,
    position: [f64; 2],
    size: [f64; 2],
}

#[derive(Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContactResult {
    position: [f64; 2],
    velocity: [f64; 2],
    impact: f64,
    horizontal: bool,
    bottom_impact: bool,
    supported_by_peer: bool,
    /// 本次（或上一帧传递下来的）最大冲量来自哪个同伴窗口。
    ///
    /// 前端据此把"撞到了谁"告诉角色自己：碰撞不只是弹开，还是一次可感知的相遇。
    #[serde(skip_serializing_if = "Option::is_none")]
    peer: Option<String>,
}

impl ContactResult {
    fn record_impact(&mut self, speed: f64, axis: usize, bottom: bool) {
        if speed > self.impact {
            self.impact = speed;
            self.horizontal = axis == 0;
            self.bottom_impact = axis == 1 && bottom;
        }
    }
}

struct PublishedBody {
    session: String,
    updated_at: Instant,
    frame: ContactFrame,
    sent: ContactResult,
    resolved: ContactResult,
}

#[derive(Default)]
pub struct PetContacts(Mutex<HashMap<String, PublishedBody>>);

struct Contact {
    /// Unit normal from the caller towards the peer, in desktop coordinates.
    normal: Vector,
    depth: f64,
    time: f64,
}

fn dot(a: Vector, b: Vector) -> f64 {
    a[0] * b[0] + a[1] * b[1]
}

fn ellipse_contact(surface: Vector, end: Vector, radii: Vector, time: f64) -> Contact {
    let length = surface[0].hypot(surface[1]);
    let boundary = surface.map(|component| component / length);
    let gradient = std::array::from_fn::<_, 2, _>(|axis| -boundary[axis] / radii[axis]);
    let gradient_length = gradient[0].hypot(gradient[1]);
    let normal = gradient.map(|component| component / gradient_length);
    let displacement = std::array::from_fn(|axis| (end[axis] - boundary[axis]) * radii[axis]);
    Contact {
        normal,
        depth: dot(displacement, normal).max(0.0),
        time,
    }
}

fn find_contact(a: &ContactFrame, b: &ContactFrame, a_first: bool) -> Option<Contact> {
    // Pet footprints keep the same aspect ratio at every window size. The sum
    // of their ellipses therefore becomes a unit circle in this coordinate space.
    let radii = std::array::from_fn(|axis| (a.size[axis] + b.size[axis]) / 2.0);
    let relative_center = |position: Vector| {
        std::array::from_fn(|axis| {
            let offset = (a.size[axis] - b.size[axis]) / 2.0;
            (position[axis] - b.position[axis] + offset) / radii[axis]
        })
    };
    let start = relative_center(a.previous);
    let end = relative_center(a.position);
    let travel = std::array::from_fn(|axis| end[axis] - start[axis]);
    let gap = dot(start, start) - 1.0;
    let approach = dot(start, travel);
    let discriminant = approach * approach - dot(travel, travel) * gap;
    if gap >= -CONTACT_EPSILON && approach < 0.0 && discriminant > 0.0 {
        let time = gap.max(0.0) / (-approach + discriminant.sqrt());
        if time <= 1.0 {
            let surface = std::array::from_fn(|axis| start[axis] + travel[axis] * time);
            return Some(ellipse_contact(surface, end, radii, time));
        }
    }

    if dot(end, end) >= 1.0 {
        return None;
    }
    // A drag or resize can start the ellipses overlapped. The label breaks ties
    // when both centres coincide and there is no previous direction to recover.
    let surface = if dot(end, end) > CONTACT_EPSILON.powi(2) {
        end
    } else if dot(start, start) > CONTACT_EPSILON.powi(2) {
        start
    } else if a_first {
        [-1.0, 0.0]
    } else {
        [1.0, 0.0]
    };
    Some(ellipse_contact(surface, end, radii, 0.0))
}

fn room(frame: &ContactFrame, direction: Vector) -> Vector {
    std::array::from_fn(|axis| {
        let space = if direction[axis] > 0.0 {
            frame.max[axis] - frame.position[axis]
        } else {
            frame.position[axis] - frame.min[axis]
        };
        space.max(0.0)
    })
}

fn mobile_normal(normal: Vector, room: Vector, tolerance: f64) -> Vector {
    std::array::from_fn(|axis| {
        if room[axis] > tolerance {
            normal[axis]
        } else {
            0.0
        }
    })
}

fn separate(a: &mut ContactFrame, b: &mut ContactFrame, normal: Vector, mut depth: f64) {
    let away = normal.map(|component| -component);
    // If an axis runs into a boundary, distribute the rest among the available axes.
    for _ in 0..4 {
        if depth <= CONTACT_EPSILON {
            break;
        }
        let a_room = room(a, away);
        let b_room = room(b, normal);
        let a_normal = mobile_normal(away, a_room, CONTACT_EPSILON);
        let b_normal = mobile_normal(normal, b_room, CONTACT_EPSILON);
        let inverse_mass = dot(a_normal, a_normal) + dot(b_normal, b_normal);
        if inverse_mass <= CONTACT_EPSILON {
            break;
        }
        let distance = depth / inverse_mass;
        for axis in 0..2 {
            let a_shift = (a_normal[axis] * distance).abs().min(a_room[axis]);
            let b_shift = (b_normal[axis] * distance).abs().min(b_room[axis]);
            a.position[axis] += a_shift * away[axis].signum();
            b.position[axis] += b_shift * normal[axis].signum();
            depth -= (a_shift + b_shift) * normal[axis].abs();
        }
    }
}

fn solve_contact(
    a: &mut ContactFrame,
    a_result: &mut ContactResult,
    b: &mut ContactFrame,
    b_result: &mut ContactResult,
    contact: Contact,
) {
    let Contact {
        normal,
        depth,
        time,
    } = contact;
    let axis = usize::from(normal[1].abs() > normal[0].abs());
    // A peer can intercept the motion before the terrain bounce at the end of the frame.
    let incoming: Vector = std::array::from_fn(|axis| {
        if time < 1.0 && (a.position[axis] - a.previous[axis]) * normal[axis] > 0.0 {
            a.incoming_velocity[axis]
        } else {
            a.velocity[axis]
        }
    });
    separate(a, b, normal, depth);

    let tolerance = 0.5 * a.scale.max(b.scale);
    let a_normal = mobile_normal(
        normal,
        room(a, normal.map(|component| -component)),
        tolerance,
    );
    let b_normal = mobile_normal(normal, room(b, normal), tolerance);
    let inverse_mass = dot(a_normal, a_normal) + dot(b_normal, b_normal);
    let incoming = std::array::from_fn(|axis| {
        if a_normal[axis] != 0.0 {
            incoming[axis]
        } else {
            a.velocity[axis]
        }
    });
    let closing = dot(incoming, normal) - dot(b.velocity, normal);
    if closing <= CONTACT_EPSILON || inverse_mass <= CONTACT_EPSILON {
        return;
    }
    // Ease out of inelastic contact as normal speed rises. Landings retain less
    // rebound than side hits so a pet can settle on a stationary peer.
    let speed = closing / a.scale.max(b.scale);
    let (bounce_start, max_restitution) = if axis == 0 {
        (200.0, 0.16)
    } else {
        (300.0, 0.10)
    };
    let bounce = max_restitution
        * ((speed - bounce_start) / (FULL_RESTITUTION_SPEED - bounce_start)).clamp(0.0, 1.0);
    let impulse = (1.0 + bounce) * closing / inverse_mass;
    for axis in 0..2 {
        if a_normal[axis] != 0.0 {
            a.velocity[axis] = incoming[axis] - impulse * a_normal[axis];
            a.incoming_velocity[axis] = a.velocity[axis];
        }
        b.velocity[axis] += impulse * b_normal[axis];
    }
    a_result.record_impact(closing, axis, normal[1] > 0.0);
    b_result.record_impact(closing, axis, normal[1] < 0.0);
    // Slow downward contact on a pinned body carries the upper pet's weight.
    if normal[1] >= 0.98
        && bounce == 0.0
        && b_normal[1] == 0.0
        && a.velocity[1].abs() < 8.0 * a.scale
    {
        a_result.supported_by_peer = true;
    }
}

impl PetContacts {
    pub(crate) fn sync(
        &self,
        label: &str,
        session: String,
        frame: Option<ContactFrame>,
        peers: Vec<ContactPeer>,
        now: Instant,
    ) -> Option<ContactResult> {
        let mut bodies = self
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        bodies.retain(|_, body| now.saturating_duration_since(body.updated_at) < LIVE_FOR);
        let Some(mut frame) = frame else {
            if bodies
                .get(label)
                .is_some_and(|body| body.session == session)
            {
                bodies.remove(label);
            }
            return None;
        };
        if !(0.0..=0.05).contains(&frame.seconds)
            || !frame.scale.is_finite()
            || frame.scale <= 0.0
            || !(0..2).all(|axis| {
                frame.position[axis].is_finite()
                    && frame.previous[axis].is_finite()
                    && frame.velocity[axis].is_finite()
                    && frame.incoming_velocity[axis].is_finite()
                    && frame.size[axis].is_finite()
                    && frame.size[axis] > 0.0
                    && frame.min[axis].is_finite()
                    && frame.max[axis].is_finite()
                    && frame.min[axis] <= frame.max[axis]
            })
        {
            return None;
        }
        let mut result = ContactResult::default();
        if let Some(old) = bodies.remove(label).filter(|body| body.session == session) {
            result.record_impact(
                old.resolved.impact,
                usize::from(!old.resolved.horizontal),
                old.resolved.bottom_impact,
            );
            // 冲量会跨帧传递一次，来源同伴也要跟着传递，否则碰撞的第二帧就丢了对象。
            result.peer = old.resolved.peer.clone();
            for axis in 0..2 {
                let shift = old.resolved.position[axis] - old.sent.position[axis];
                let velocity_change = old.resolved.velocity[axis] - old.sent.velocity[axis];
                frame.previous[axis] += shift;
                frame.position[axis] =
                    (frame.position[axis] + shift + velocity_change * frame.seconds)
                        .clamp(frame.min[axis], frame.max[axis]);
                frame.velocity[axis] += velocity_change;
                frame.incoming_velocity[axis] += velocity_change;
            }
        }

        let mut candidates: Vec<_> = peers
            .into_iter()
            .filter_map(|peer| {
                if peer.label == label
                    || !(0..2).all(|axis| {
                        peer.position[axis].is_finite()
                            && peer.size[axis].is_finite()
                            && peer.size[axis] > 0.0
                    })
                {
                    return None;
                }
                let fixed = ContactFrame {
                    position: peer.position,
                    previous: peer.position,
                    size: peer.size,
                    velocity: [0.0; 2],
                    incoming_velocity: [0.0; 2],
                    min: peer.position,
                    max: peer.position,
                    ..frame
                };
                let other = bodies.get(&peer.label).map_or(&fixed, |body| &body.frame);
                let time = find_contact(&frame, other, label < peer.label.as_str())?.time;
                Some((peer.label, fixed, time))
            })
            .collect();
        candidates.sort_by(|a, b| a.2.total_cmp(&b.2).then(a.0.cmp(&b.0)));
        for (peer, mut fixed, _) in candidates {
            let mut fixed_result = ContactResult::default();
            let (other, received) = match bodies.get_mut(&peer) {
                Some(body) => (&mut body.frame, &mut body.resolved),
                None => (&mut fixed, &mut fixed_result),
            };
            if let Some(contact) = find_contact(&frame, other, label < peer.as_str()) {
                let before = result.impact;
                let before_other = received.impact;
                solve_contact(&mut frame, &mut result, other, received, contact);
                if result.impact > before {
                    result.peer = Some(peer.clone());
                }
                // 被推的一方同样要知道自己撞上了谁：接触是双方共享的事实。
                if received.impact > before_other {
                    received.peer = Some(label.to_owned());
                }
                received.position = other.position;
                received.velocity = other.velocity;
            }
        }
        result.position = frame.position;
        result.velocity = frame.velocity;
        bodies.insert(
            label.to_owned(),
            PublishedBody {
                session,
                updated_at: now,
                frame,
                sent: result.clone(),
                resolved: ContactResult {
                    impact: 0.0,
                    ..result.clone()
                },
            },
        );
        Some(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(previous: [f64; 2], position: [f64; 2], velocity: [f64; 2]) -> ContactFrame {
        ContactFrame {
            previous,
            position,
            velocity,
            incoming_velocity: velocity,
            size: [40.0, 60.0],
            min: [0.0; 2],
            max: [960.0, 540.0],
            scale: 1.0,
            seconds: 0.016,
        }
    }

    fn peer(label: &str, position: [f64; 2]) -> ContactPeer {
        ContactPeer {
            label: label.into(),
            position,
            size: [40.0, 60.0],
        }
    }

    fn publish(
        contacts: &PetContacts,
        label: &str,
        frame: ContactFrame,
        peers: Vec<ContactPeer>,
        now: Instant,
    ) -> ContactResult {
        contacts
            .sync(label, label.into(), Some(frame), peers, now)
            .unwrap()
    }

    fn near(actual: f64, expected: f64) {
        assert!((actual - expected).abs() < 1e-6, "{actual} != {expected}");
    }

    #[test]
    fn shared_impulse_pushes_both_bodies_once() {
        for (target_speed, striker_after, target_after) in [
            (250.0, 325.0, 325.0),
            (0.0, 192.0, 208.0),
            (-400.0, -48.0, 48.0),
        ] {
            let contacts = PetContacts::default();
            let now = Instant::now();
            let target = [240.0, 540.0];
            publish(
                &contacts,
                "target",
                frame(target, target, [target_speed, 0.0]),
                vec![],
                now,
            );
            let strike = publish(
                &contacts,
                "striker",
                frame([195.0, 540.0], [201.4, 540.0], [400.0, 0.0]),
                vec![peer("target", [400.0, 540.0])],
                now,
            );
            near(strike.velocity[0], striker_after);
            assert!(strike.horizontal);
            let predicted = [target[0] + target_speed * 0.016, target[1]];
            let pushed = publish(
                &contacts,
                "target",
                frame(target, predicted, [target_speed, 0.0]),
                vec![peer("striker", strike.position)],
                now,
            );
            near(pushed.velocity[0], target_after);
            near(
                strike.velocity[0] + pushed.velocity[0],
                400.0 + target_speed,
            );
            assert!(pushed.position[0] >= strike.position[0] + 40.0);
            assert_eq!(pushed.impact, 400.0 - target_speed);
            let mut next = pushed.position;
            next[0] += target_after * 0.016;
            let separated = publish(
                &contacts,
                "target",
                frame(pushed.position, next, pushed.velocity),
                vec![peer("striker", strike.position)],
                now,
            );
            assert_eq!(separated.impact, 0.0);
            near(separated.velocity[0], target_after);
        }
    }

    #[test]
    fn wall_and_inactive_peer_absorb_push() {
        let contacts = PetContacts::default();
        let now = Instant::now();
        let target = [960.0, 540.0];
        publish(
            &contacts,
            "target",
            frame(target, target, [0.0; 2]),
            vec![],
            now,
        );
        let approach = frame([918.0, 540.0], [924.4, 540.0], [400.0, 0.0]);
        for now in [now, now + LIVE_FOR] {
            let hit = publish(
                &contacts,
                "striker",
                approach,
                vec![peer("target", target)],
                now,
            );
            near(hit.position[0], 920.0);
            near(hit.velocity[0], -16.0);
        }
    }

    #[test]
    fn fast_motion_hits_the_first_face_even_after_crossing_the_peer() {
        let contacts = PetContacts::default();
        let hit = publish(
            &contacts,
            "striker",
            frame([150.0, 300.0], [380.0, 300.0], [2300.0, 0.0]),
            vec![peer("target", [240.0, 300.0])],
            Instant::now(),
        );
        near(hit.position[0], 200.0);
        near(hit.velocity[0], -368.0);
        near(hit.velocity[1], 0.0);
    }

    #[test]
    fn upward_strike_reaches_the_other_pets_feet_on_its_next_tick() {
        let contacts = PetContacts::default();
        let now = Instant::now();
        let upper = [240.0, 200.0];
        publish(&contacts, "upper", frame(upper, upper, [0.0; 2]), vec![], now);
        let hit = publish(
            &contacts,
            "lower",
            frame([240.0, 280.0], [240.0, 250.0], [0.0, -900.0]),
            vec![peer("upper", upper)],
            now,
        );
        assert!(hit.impact > 0.0 && !hit.bottom_impact);
        let feet = publish(&contacts, "upper", frame(upper, upper, [0.0; 2]), vec![], now);
        assert!(feet.bottom_impact && !feet.horizontal);
        assert_eq!(feet.peer.as_deref(), Some("lower"));
    }

    #[test]
    fn falling_contact_precedes_the_floor_and_settles_on_the_peer() {
        let contacts = PetContacts::default();
        let now = Instant::now();
        let target = [240.0, 540.0];
        publish(
            &contacts,
            "target",
            frame(target, target, [0.0; 2]),
            vec![],
            now,
        );
        let mut fall = frame([240.0, 470.0], [240.0, 540.0], [0.0, -300.0]);
        fall.incoming_velocity[1] = 1000.0;
        let hit = publish(
            &contacts,
            "falling",
            fall,
            vec![peer("target", target)],
            now,
        );
        near(hit.position[1], 480.0);
        near(hit.velocity[1], -100.0);
        near(hit.velocity[0], 0.0);
        assert!(!hit.horizontal);
        assert!(hit.bottom_impact);
        let head = publish(&contacts, "target", frame(target, target, [0.0; 2]), vec![], now);
        assert!(head.impact > 0.0 && !head.bottom_impact);
        let next = frame(hit.position, [240.0, 484.16], [0.0, 260.0]);
        let rested = publish(
            &contacts,
            "falling",
            next,
            vec![peer("target", target)],
            now,
        );
        near(rested.position[1], 480.0);
        assert!(rested.supported_by_peer);
        assert_eq!(rested.velocity[1], 0.0);
    }

    #[test]
    fn overlapping_rectangle_corners_do_not_count_as_ellipse_contact() {
        let contacts = PetContacts::default();
        let hit = publish(
            &contacts,
            "striker",
            frame([195.0, 484.0], [208.0, 484.5], [800.0, 30.0]),
            vec![peer("target", [240.0, 540.0])],
            Instant::now(),
        );
        assert_eq!(hit.position, [208.0, 484.5]);
        assert_eq!(hit.velocity, [800.0, 30.0]);
        assert_eq!(hit.impact, 0.0);
    }

    #[test]
    fn an_oblique_hit_preserves_tangential_speed() {
        let contacts = PetContacts::default();
        let at = Instant::now();
        let target = [240.0, 300.0];
        publish(
            &contacts,
            "target",
            frame(target, target, [0.0; 2]),
            vec![],
            at,
        );
        // In normalised coordinates the first contact is (-0.6, -0.8).
        let hit = publish(
            &contacts,
            "striker",
            frame([208.0, 252.0], [220.0, 252.0], [750.0, 0.0]),
            vec![peer("target", target)],
            at,
        );
        let tangent = [8.0, -9.0];
        near(dot(hit.velocity, tangent), dot([750.0, 0.0], tangent));
        assert!(hit.velocity[0] > 0.0 && hit.velocity[0] < 750.0 && hit.velocity[1] < 0.0);
        assert!(hit.horizontal);
        let pushed = publish(
            &contacts,
            "target",
            frame(target, target, [0.0; 2]),
            vec![peer("striker", hit.position)],
            at,
        );
        near(hit.velocity[0] + pushed.velocity[0], 750.0);
        near(hit.velocity[1] + pushed.velocity[1], 0.0);
        assert!(pushed.velocity[0] > 0.0 && pushed.velocity[1] > 0.0);
    }

    #[test]
    fn different_sizes_share_the_same_ellipse_aspect_ratio() {
        let mut larger = frame([240.0, 300.0], [240.0, 300.0], [0.0; 2]);
        larger.size = [60.0, 90.0];
        let smaller = frame([205.0, 255.0], [225.0, 255.0], [1000.0, 0.0]);
        // Centre separation at contact is (30, 60), scaled by (50, 75).
        let hit = find_contact(&smaller, &larger, true).unwrap();
        near(hit.time, 0.75);
        assert!(hit.normal[0] > hit.normal[1] && hit.normal[1] > 0.0);
    }
}
