//! An agent takes a folder of negatives to finished photos: over MCP and the
//! socket, with the real stitcher and real files. Only the window is missing.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use stitch_application::{AgentConfig, RollService, StitchService, SystemClock};
use stitch_domain::{ImageLocator, ImageRepository, RgbaImage};
use stitch_imaging::{BilinearCompositor, FileImageRepository, JpegPictures};
use stitch_storage::AgentSocket;
use stitch_testkit::fixtures::textured_rgba;
use stitch_ui_core::{agent_channel, Jobs, Workbench};
use stitch_vision::{RansacHomographyEstimator, RatioMatcher, SiftExtractor};

/// The part of `scene` from `x`, as a negative with an orange mask.
fn negative(scene: &RgbaImage, x: u32) -> RgbaImage {
    RgbaImage::from_fn(480, scene.height(), |dx, y| {
        let [red, green, blue, alpha] = scene.pixel(x + dx, y);
        let through = |value: u8, base: f32| ((255 - value) as f32 * base) as u8;
        [
            through(red, 0.9),
            through(green, 0.6),
            through(blue, 0.4),
            alpha,
        ]
    })
}

struct Agent {
    input: UnixStream,
    output: BufReader<UnixStream>,
}

impl Agent {
    fn start(socket: AgentSocket) -> Self {
        let (input, stdin) = UnixStream::pair().unwrap();
        let (output, stdout) = UnixStream::pair().unwrap();
        output
            .set_read_timeout(Some(Duration::from_secs(60)))
            .unwrap();
        std::thread::spawn(move || {
            stitch_agent::run_bridge(BufReader::new(stdin), stdout, move || socket.connect())
        });
        Self {
            input,
            output: BufReader::new(output),
        }
    }

    /// Calls a tool and returns its content.
    fn call(&mut self, tool: &str, arguments: Value) -> Vec<Value> {
        let request = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {
            "name": tool, "arguments": arguments,
            "_meta": {
                "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                "io.modelcontextprotocol/clientCapabilities": {},
            },
        }});
        writeln!(self.input, "{request}").unwrap();
        let mut line = String::new();
        self.output.read_line(&mut line).unwrap();
        let answer: Value = serde_json::from_str(&line).unwrap();
        let result = &answer["result"];
        assert_eq!(result["isError"], false, "{tool}: {answer}");
        result["content"].as_array().unwrap().clone()
    }

    /// The JSON at the end of the content.
    fn read(&mut self, tool: &str, arguments: Value) -> Value {
        let content = self.call(tool, arguments);
        let text = content.last().unwrap()["text"].as_str().unwrap();
        serde_json::from_str(text).unwrap()
    }
}

fn work_as_agent(agent: &mut Agent, scans: &Path, exports: &Path) {
    let roll = agent.read(
        "import_scans",
        json!({"paths": [scans], "roll_name": "Lisbon 1998"}),
    );
    assert_eq!(roll["name"], "Lisbon 1998");
    assert_eq!(roll["frames"].as_array().unwrap().len(), 3);

    let sheet = agent.call("contact_sheet", json!({}));
    assert_eq!(sheet[0]["mimeType"], "image/jpeg");

    let roll = agent.read("group_frames", json!({"frames": [1, 2]}));
    let id = roll["panoramas"][0]["panorama"].clone();
    let roll = agent.read("stitch", json!({}));
    assert_eq!(roll["panoramas"][0]["state"], "stitched", "{roll}");
    assert!(roll["panoramas"][0]["size"][0].as_u64().unwrap() >= 700);

    // Invert, then take the orange cast away with the tone range.
    let photos = json!([{"panorama": id}, {"frame": 3}]);
    agent.read("adjust", json!({"photos": photos, "invert": true}));
    let view = agent.read("view_photo", json!({"photo": {"panorama": id}}));
    let range = &view["tone_range"];
    let dark = |channel: &str| range[channel]["darkest"].as_f64().unwrap();
    assert!(dark("blue") > dark("red") + 0.3, "{range}");
    let points = |channel: &str| json!({"black": range[channel]["darkest"], "white": range[channel]["brightest"]});
    let adjusted = agent.read(
        "adjust",
        json!({
            "photos": photos,
            "levels": {"red": points("red"), "green": points("green"), "blue": points("blue")},
            "exposure": 0.1,
            "contrast": 0.05,
        }),
    );
    assert_eq!(adjusted["adjusted"][0]["before"]["exposure"], json!(0.0));
    assert_eq!(adjusted["adjusted"][0]["after"]["exposure"], json!(0.1));
    let view = agent.read("view_photo", json!({"photo": {"panorama": id}}));
    let blue = view["histogram"]["blue"].as_array().unwrap();
    let shadows: f64 = blue[..8].iter().filter_map(Value::as_f64).sum();
    assert!(shadows > 0.0, "{blue:?}");

    let crop = json!({"left": 0.25, "top": 0.0, "right": 0.75, "bottom": 1.0});
    agent.read("adjust", json!({"photos": [{"frame": 3}], "crop": crop}));
    let mut points = json!([[0.0, 0.0], [0.2, 0.2], [1.0, 1.0]]);
    let bend = |agent: &mut Agent, points: &Value| {
        let change = json!({"photos": [{"frame": 3}], "curves": {"red": points}});
        agent.read("adjust", change);
        let roll = agent.read("get_roll", json!({}));
        roll["frames"][2]["edits"]["curves"]["red"].clone()
    };
    assert_eq!(bend(agent, &points), points);
    points[1] = json!([0.6, 0.7]);
    assert_eq!(bend(agent, &points), points);
    assert_eq!(bend(agent, &json!([])), json!([[0.0, 0.0], [1.0, 1.0]]));

    for rotation in [90.0, 180.0] {
        let turn = json!({"photos": [{"frame": 3}], "rotate_right": 1});
        let turned = agent.read("adjust", turn);
        assert_eq!(turned["adjusted"][0]["after"]["rotation"], json!(rotation));
    }
    agent.read(
        "adjust",
        json!({"photos": [{"frame": 3}], "rotate_left": 2}),
    );
    agent.read("export", json!({"format": "png", "parent_folder": exports}));
}

#[test]
fn an_agent_takes_negatives_to_finished_photos() {
    let folder = tempfile::tempdir().unwrap();
    let scans = folder.path().join("scans");
    let exports = folder.path().join("exports");
    let repository = Arc::new(FileImageRepository::default());
    let scene = textured_rgba(760, 440, 21);
    let single = textured_rgba(480, 440, 5);
    for (name, scan) in [
        ("1.png", negative(&scene, 0)),
        ("2.png", negative(&scene, 280)),
        ("3.png", negative(&single, 0)),
    ] {
        let path = ImageLocator::from(scans.join(name).as_path());
        repository.save(&path, &scan).unwrap();
    }

    let wake: stitch_ui_core::Wake = Arc::new(|| {});
    let mut jobs = Jobs::new(
        RollService::new(repository.clone()),
        StitchService::new(
            Arc::new(SiftExtractor::default()),
            Arc::new(RatioMatcher),
            Arc::new(RansacHomographyEstimator::default()),
            Arc::new(BilinearCompositor),
            Arc::new(SystemClock),
        ),
        wake.clone(),
        Arc::new(|| {}),
    );
    let mut workbench = Workbench::new();
    let config = AgentConfig::default();

    let (mut agents, door) = agent_channel(config, wake, Arc::new(JpegPictures));
    let socket = AgentSocket::at(folder.path().join("agent.sock"));
    let open = socket.open().unwrap();
    stitch_agent::serve(open.listener.try_clone().unwrap(), Arc::new(door));

    let done = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let work = scope.spawn(|| {
            let finished = std::panic::catch_unwind(|| {
                work_as_agent(&mut Agent::start(socket), &scans, &exports);
            });
            done.store(true, Ordering::Release);
            finished
        });
        while !done.load(Ordering::Acquire) {
            let mut polled = jobs.poll(&mut workbench);
            agents.take_news(&workbench, &jobs, &mut polled);
            agents.serve(&mut workbench, &mut jobs, false);
            std::thread::sleep(Duration::from_millis(1));
        }
        if let Err(panic) = work.join().unwrap() {
            std::panic::resume_unwind(panic);
        }
    });

    let mut widths: Vec<u32> = std::fs::read_dir(exports.join("Lisbon 1998"))
        .unwrap()
        .map(|file| {
            let path = file.unwrap().path();
            let photo = repository.load(&ImageLocator::from(path.as_path()));
            photo.unwrap().image.width()
        })
        .collect();
    widths.sort_unstable();
    assert_eq!(widths.len(), 2);
    assert_eq!(widths[0], 240);
    assert!(widths[1] >= 700, "{widths:?}");
}
