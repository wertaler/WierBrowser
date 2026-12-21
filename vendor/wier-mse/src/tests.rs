use super::*;

#[test]
fn unsupported_types() {
    for bad in [
        "",
        "video/mp4",
        "audio/webm; codecs=vp9",
        "video/mp4; codecs=avc1.ffffff",
        "video/webm; codecs=vp09.99.10.08",
        "audio/mp4; codecs=mp4a.40.2junk",
        "video/mp4; codecs=\"avc1.42E01E, mp4a.40.2\"",
    ] {
        assert!(!supported(bad), "{bad}");
    }
}

#[test]
fn invalid_init_is_an_error_and_a_fresh_init_recovers() {
    let mut s = Stream::new("video/mp4; codecs=avc1.42E01E").unwrap();
    let append = |bytes: &[u8]| Operation::Append {
        bytes: bytes.to_vec(),
        offset: 1.,
        sequence: false,
        window: (1., 2.),
    };
    assert!(s.update(append(b"bad init")).is_err());
    assert!(s.ranges().is_empty());
    s.update(append(include_bytes!("../fixtures/avc.mp4")))
        .unwrap();
    let r = s.ranges();
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].0, 1.);
    assert!(r[0].1 <= 2. && r[0].1 > 1.8);
}

#[test]
fn fragmented_streams() {
    for (mime, data) in [
        (
            "video/mp4; codecs=\"avc1.42E01E\"",
            include_bytes!("../fixtures/avc.mp4").as_slice(),
        ),
        (
            "video/webm; codecs=\"vp09.00.10.08\"",
            include_bytes!("../fixtures/vp9.webm").as_slice(),
        ),
        (
            "audio/mp4; codecs=\"mp4a.40.2\"",
            include_bytes!("../fixtures/aac.mp4").as_slice(),
        ),
        (
            "audio/webm; codecs=\"opus\"",
            include_bytes!("../fixtures/opus.webm").as_slice(),
        ),
    ] {
        eprintln!("testing {mime}");
        assert!(supported(mime), "{mime}");
        let mut stream = Stream::new(mime).unwrap();
        for bytes in data.chunks(917) {
            stream
                .update(Operation::Append {
                    bytes: bytes.to_vec(),
                    offset: 0.,
                    sequence: false,
                    window: (0., f64::INFINITY),
                })
                .unwrap();
        }
        eprintln!("ranges {:?}", stream.ranges());
        assert!(stream.initialized() && stream.latest_start() > 1.5);
        let mut pictures = 0;
        for i in 0..80 {
            let picture = stream.poll(i as f64 / 100., true, 0., 1., true).unwrap();
            if let Some(p) = picture {
                assert_eq!((p.width, p.height, p.pixels.len()), (64, 48, 64 * 48 * 4));
                assert!(p.pixels.iter().any(|&v| v != 0));
                pictures += 1;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        eprintln!("position {:?}", stream.position());
        assert!(stream.position().is_some_and(|t| t > 0.1));
        if stream.video() {
            assert!(pictures >= 2, "no decoded video for {mime}");
        } else {
            assert!(stream.decoded_pcm(), "no decoded audio for {mime}");
        }
        stream.update(Operation::Remove(0., f64::INFINITY)).unwrap();
        assert!(stream.ranges().is_empty());
    }
}
