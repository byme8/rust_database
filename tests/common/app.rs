use rust_database::{
    Id, RemotePeer, Result, SegmentServer,
    discussion::{AuthorKind, BoardView, Discussions},
};
use std::{
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    time::{Duration, Instant},
};

const ROLE: &str = "RUST_DB_APP_ROLE";
const PLACE: &str = "RUST_DB_APP_PLACE";
const POLL: Duration = Duration::from_millis(20);
const WAIT: Duration = Duration::from_secs(10);

pub struct App {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    pub hello: String,
}

impl App {
    pub fn writer(directory: &Path) -> Result<Self> {
        Self::start("writer", directory.to_str().unwrap())
    }

    pub fn reader(directory: &Path, addr: &str) -> Result<Self> {
        std::fs::create_dir_all(directory)?;
        Self::start("reader", &format!("{addr}|{}", directory.display()))
    }

    fn start(role: &str, place: &str) -> Result<Self> {
        let mut child = Command::new(std::env::current_exe()?)
            .args(["--exact", "app_process", "--nocapture"])
            .env(ROLE, role)
            .env(PLACE, place)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let mut app = Self {
            input: child.stdin.take().unwrap(),
            output: BufReader::new(child.stdout.take().unwrap()),
            child,
            hello: String::new(),
        };
        app.hello = app.receive()?;
        Ok(app)
    }

    pub fn receive(&mut self) -> Result<String> {
        let mut line = String::new();
        while self.output.read_line(&mut line)? > 0 {
            if let Some((_, reply)) = line.trim_end().split_once('@') {
                return match reply.split_once(' ').unwrap_or((reply, "")) {
                    ("ok", value) => Ok(value.to_owned()),
                    (_, error) => Err(error.to_owned().into()),
                };
            }
            line.clear();
        }
        Err("app exited".into())
    }

    pub fn send(&mut self, command: &str) -> Result<()> {
        writeln!(self.input, "{command}")?;
        Ok(self.input.flush()?)
    }

    pub fn ask(&mut self, command: &str) -> Result<String> {
        self.send(command)?;
        self.receive()
    }

    pub fn post(&mut self, thread: &str, text: &str) -> Result<u64> {
        Ok(self.ask(&format!("post {thread} {text}"))?.parse()?)
    }

    pub fn read(&mut self, thread: &str) -> Result<Vec<String>> {
        let reply = self.ask(&format!("read {thread}"))?;
        Ok(reply
            .split('|')
            .filter(|s| !s.is_empty())
            .map(Into::into)
            .collect())
    }

    pub fn wait_for(&mut self, thread: &str, expected: &[&str]) -> Result<()> {
        let deadline = Instant::now() + WAIT;
        loop {
            let actual = self.read(thread)?;
            if actual == expected {
                return Ok(());
            }
            if Instant::now() > deadline {
                return Err(format!("thread {thread}: {actual:?}, expected {expected:?}").into());
            }
            std::thread::sleep(POLL);
        }
    }

    pub fn kill(mut self) -> Result<()> {
        self.child.kill()?;
        self.child.wait()?;
        Ok(())
    }
}

impl Drop for App {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn read(view: &BoardView, thread: &str) -> Result<String> {
    let messages = view.messages(Id::new(thread.parse()?), None, 1000)?;
    let texts: Vec<_> = messages.into_iter().map(|(_, m)| m.text).collect();
    Ok(texts.join("|"))
}

fn serve(hello: &str, mut handle: impl FnMut(&[&str]) -> Result<String>) -> Result<()> {
    println!("@ok {hello}");
    for line in std::io::stdin().lines() {
        let line = line?;
        let words: Vec<_> = line.splitn(3, ' ').collect();
        match handle(&words) {
            Ok(reply) => println!("@ok {reply}"),
            Err(error) => println!("@err {error}"),
        }
    }
    Ok(())
}

fn writer(directory: &Path) -> Result<()> {
    let db = Discussions::open(directory.join("database"))?;
    let author = match db.view().author(Id::new(1))? {
        Some(_) => Id::new(1),
        None => db.add_author("Writer", AuthorKind::Human)?,
    };
    let mut publisher = None;
    let mut server = None;
    serve("ready", |command| match command {
        ["start", title] => Ok(db.start(title, author)?.raw().to_string()),
        ["post", thread, text] => {
            let id = db.post(Id::new(thread.parse()?), author, None, text)?;
            Ok(id.raw().to_string())
        }
        ["read", thread] => read(&db.view(), thread),
        ["share"] => {
            let path = directory.join("segments");
            publisher = Some(db.publish_in_background(&path, POLL)?);
            server = Some(SegmentServer::start(&path)?);
            Ok(server.as_ref().unwrap().addr().to_string())
        }
        _ => Err("unknown command".into()),
    })
}

fn reader(place: &str) -> Result<()> {
    let (addr, cache) = place.split_once('|').ok_or("bad place")?;
    let peer = RemotePeer::connect(addr.parse()?, Path::new(cache), 1 << 20)?;
    let _follower = peer.follow(POLL)?;
    serve("ready", |command| match command {
        ["read", thread] => read(&peer.snapshot().into(), thread),
        _ => Err("unknown command".into()),
    })
}

pub fn run_if_child() {
    let Ok(role) = std::env::var(ROLE) else {
        return;
    };
    let place = std::env::var(PLACE).unwrap();
    let result = match role.as_str() {
        "writer" => writer(Path::new(&place)),
        _ => reader(&place),
    };
    if let Err(error) = result {
        println!("@err {error}");
    }
}
