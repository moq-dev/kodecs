//! str0m plays H.264 and Opus from one shared ring each, as a WHEP viewer does: it writes the offer,
//! controls ICE, loses packets, and asks for them again. Both sides run on virtual time.
#![forbid(unsafe_code)]
use kodecs_webrtc::*;
use std::{
    collections::BTreeMap,
    net::SocketAddr,
    num::{NonZeroU16, NonZeroUsize},
    time::{Duration, Instant},
};
use str0m::{
    Candidate, Event, Input, Output, Rtc,
    change::SdpAnswer,
    media::{Direction as Way, MediaKind as Kind},
    net::{Protocol as Transport, Receive},
};

const DELAY: Duration = Duration::from_millis(10);
const FRAMES: u32 = 150;

/// The SSRCs of a section's media and RTX.
fn streams(answer: &Media, section: u32) -> (Stream, Stream) {
    let format = &answer.encodings[0];
    // Without RTX, as for Opus, nothing uses the second.
    let rtx = answer.encodings.get(1).map_or(127, |rtx| rtx.payload_type);
    let stream = |ssrc, payload_type| Stream {
        ssrc: section * 10 + ssrc,
        payload_type,
        // The number wraps early on.
        first_sequence: 65500,
    };
    (stream(1, format.payload_type), stream(2, rtx))
}

struct Track {
    ring: SharedRing,
    viewer: ViewerCursor,
    packetizer: Packetizer,
    ssrc: u32,
    mid: String,
    extension: u8,
}

#[test]
fn str0m_plays_from_a_shared_ring() {
    for setup in [Setup::Passive, Setup::Active] {
        play(setup);
    }
}

fn play(setup: Setup) {
    str0m::crypto::from_feature_flags().install_process_default();
    let epoch = Instant::now();
    let server: SocketAddr = "192.0.2.1:3478".parse().unwrap();
    let client: SocketAddr = "192.0.2.2:40000".parse().unwrap();

    let mut rtc = Rtc::builder().build(epoch);
    rtc.add_local_candidate(Candidate::host(client, "udp").unwrap());
    let mut change = rtc.sdp_api();
    for kind in [Kind::Video, Kind::Audio] {
        change.add_media(kind, Way::RecvOnly, None, None, None);
    }
    let (offer, pending) = change.apply().unwrap();

    let offer = parse_offer(&offer.to_sdp_string()).unwrap();
    let credentials = IceCredentials::from_random([1; 24]);
    let identity = DtlsIdentity::generate().unwrap();
    let mut answer = offer.clone();
    answer.ice_lite = true;
    answer.ice_options.clear();
    answer.setup = setup;
    answer.username_fragment = credentials.username_fragment().into();
    answer.password = credentials.password().into();
    answer.fingerprint = identity.fingerprint();
    answer.candidates = vec![HostCandidate {
        address: server.try_into().unwrap(),
        priority: 2130706431,
    }];
    answer.end_of_candidates = true;
    for media in &mut answer.media {
        media.direction = Direction::SendOnly;
        let codec = if media.kind == MediaKind::Video { Codec::H264 } else { Codec::Opus };
        let first = media.encodings.iter().find(|e| e.codec() == Some(codec)).unwrap();
        let first = first.payload_type;
        media
            .encodings
            .retain(|e| e.payload_type == first || e.associated() == Some(first));
        media.extensions.retain(|e| e.uri.ends_with("sdes:mid"));
    }
    let text = write_answer(&offer, &answer).unwrap();
    let accepted = SdpAnswer::from_sdp_string(&text).unwrap();
    rtc.sdp_api().accept_answer(pending, accepted).unwrap();

    let peer = IceCredentials::new(&offer.username_fragment, &offer.password).unwrap();
    let ice = IceConfig::new(IceMode::Lite, vec![server], credentials, peer, [2; 32]);
    let config = SessionConfig::new(ice, identity, setup, offer.fingerprint);
    let mut session = Session::new(Duration::ZERO, config).unwrap();

    let mut tracks: Vec<_> = (1..)
        .zip(&answer.media)
        .map(|(section, media)| {
            let ring = SharedRing::new(NonZeroU16::new(256).unwrap()).unwrap();
            let (stream, rtx) = streams(media, section);
            Track {
                viewer: ring.subscribe(stream, rtx, 0).unwrap(),
                ring,
                packetizer: Packetizer::new(
                    media.encodings[0].codec().unwrap(),
                    NonZeroU16::new(1000).unwrap(),
                    NonZeroUsize::new(1 << 20).unwrap(),
                ),
                ssrc: stream.ssrc,
                mid: media.mid.clone(),
                extension: media.extensions[0].id,
            }
        })
        .collect();

    // By arrival: whether it is for str0m, and the contents.
    let mut flight: BTreeMap<(Duration, u64), (bool, Vec<u8>)> = BTreeMap::new();
    let mut count = 0;
    let mut post = |flight: &mut BTreeMap<_, _>, now: Duration, to_client: bool, data: &[u8]| {
        count += 1;
        flight.insert((now + DELAY, count), (to_client, data.to_vec()));
    };
    let mut now = Duration::ZERO;
    let mut start = None;
    let mut frame = 0;
    let (mut lost, mut resent) = (0, 0);
    let mut played = [Vec::new(), Vec::new()];
    let picture = |frame: u32| {
        let size = if frame.is_multiple_of(30) { 5000 } else { 1500 };
        let kind = if frame.is_multiple_of(30) { 0x65 } else { 0x41 };
        [&[kind][..], &vec![frame as u8 | 1; size]].concat()
    };
    let sound = |frame: u32| vec![0xf8, frame as u8, 3, 4];
    const SPS: [u8; 10] = [0x67, 0x42, 0xe0, 0x1f, 0x8c, 0x8d, 0x40, 0x50, 0x1e, 0xd0];
    const PPS: [u8; 4] = [0x68, 0xce, 0x3c, 0x80];

    while now < Duration::from_secs(10) {
        let mut out = [0; 1500];
        while let Some(transmit) = session.poll_transmit(now, &mut out).unwrap() {
            post(&mut flight, now, true, &out[..transmit.len]);
        }
        if session.state() == SessionState::Connected && rtc.is_connected() {
            let begin = *start.get_or_insert(now);
            while frame < FRAMES && now >= begin + Duration::from_millis(33) * frame {
                let (picture, sound) = (picture(frame), sound(frame));
                let video: &[&[u8]] = if frame.is_multiple_of(30) {
                    &[&SPS, &PPS, &picture]
                } else {
                    &[&picture]
                };
                for (track, (units, rate)) in tracks.iter_mut().zip([(video, 90), (&[&sound[..]][..], 48)]) {
                    let timestamp = frame * 33 * rate;
                    for packet in track.packetizer.packetize(units, timestamp, false, false).unwrap() {
                        track.ring.push(packet).unwrap();
                    }
                    let mid = Extension { id: track.extension, value: track.mid.as_bytes() };
                    while let Some(transmit) = session
                        .send(now, &track.ring, &mut track.viewer, 0xbede, &[mid], &mut out)
                        .unwrap()
                    {
                        // Lose a run of video now and then, but not the start.
                        let video = track.ssrc == tracks_video(&answer);
                        if video && frame > 5 && frame < FRAMES - 10 && frame % 7 < 1 {
                            lost += 1;
                        } else {
                            post(&mut flight, now, true, &out[..transmit.len]);
                        }
                    }
                }
                frame += 1;
            }
        }
        let wake = loop {
            match rtc.poll_output().unwrap() {
                Output::Timeout(at) => break at.saturating_duration_since(epoch),
                Output::Transmit(transmit) => {
                    assert_eq!(transmit.destination, server);
                    post(&mut flight, now, false, &transmit.contents);
                }
                Output::Event(Event::MediaData(media)) => {
                    let audio = media.params.spec().codec.is_audio();
                    played[usize::from(audio)].push(media.data.to_vec());
                }
                Output::Event(_) => {}
            }
        };

        // The next thing to happen, or a tick for the publisher.
        let next = flight.keys().next().map(|key| key.0);
        now = [Some(now + Duration::from_millis(5)), Some(wake), next, session.deadline()]
            .into_iter()
            .flatten()
            .min()
            .unwrap()
            .max(now + Duration::from_micros(100));
        rtc.handle_input(Input::Timeout(epoch + now)).unwrap();
        while let Some(entry) = flight.first_entry().filter(|entry| entry.key().0 <= now) {
            let (to_client, mut data) = entry.remove();
            if to_client {
                let receive = Receive {
                    proto: Transport::Udp,
                    source: server,
                    destination: client,
                    contents: data[..].try_into().unwrap(),
                };
                rtc.handle_input(Input::Receive(epoch + now, receive)).unwrap();
                while let Output::Event(_) | Output::Transmit(_) = {
                    let output = rtc.poll_output().unwrap();
                    if let Output::Transmit(transmit) = &output {
                        post(&mut flight, now, false, &transmit.contents);
                    }
                    if let Output::Event(Event::MediaData(media)) = &output {
                        let audio = media.params.spec().codec.is_audio();
                        played[usize::from(audio)].push(media.data.to_vec());
                    }
                    output
                } {}
                continue;
            }
            let received = session.handle_input(now, server, client, &mut data).unwrap();
            if let Received::Rtcp(packets) = received {
                for packet in packets {
                    let RtcpPacket::GenericNack { media, lost, .. } = packet else {
                        continue;
                    };
                    let track = tracks.iter_mut().find(|track| track.ssrc == media).unwrap();
                    let mid = Extension { id: track.extension, value: track.mid.as_bytes() };
                    for sequence in lost.into_iter().flat_map(Nack::sequences) {
                        let transmit = session
                            .retransmit(now, &track.ring, &mut track.viewer, sequence, 0xbede, &[mid], &mut out)
                            .unwrap();
                        if let Some(transmit) = transmit {
                            resent += 1;
                            post(&mut flight, now, true, &out[..transmit.len]);
                        }
                    }
                }
            }
            while let Some(transmit) = session.poll_transmit(now, &mut out).unwrap() {
                post(&mut flight, now, true, &out[..transmit.len]);
            }
        }
    }

    assert!(lost > 20 && resent >= lost, "{lost} lost, {resent} resent");
    let [video, audio] = played;
    let expected: Vec<_> = (0..FRAMES).map(sound).collect();
    assert_eq!(audio, expected);
    assert_eq!(video.len(), FRAMES as usize);
    for (frame, data) in (0..).zip(&video) {
        // str0m writes Annex B.
        let picture = picture(frame);
        assert!(data.ends_with(&picture), "frame {frame} is damaged");
        let sets = [&SPS[..], &PPS].iter().all(|set| data.windows(set.len()).any(|w| w == *set));
        assert_eq!(sets, frame.is_multiple_of(30));
    }
    println!("{setup:?}: {lost} lost, {resent} resent");
}

fn tracks_video(answer: &Description) -> u32 {
    let video = answer.media.iter().position(|media| media.kind == MediaKind::Video);
    video.unwrap() as u32 * 10 + 11
}
