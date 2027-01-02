//! The tests' stand-in for Discord as a program, to try the recorder in a running Loreforge without
//! Discord and its internet connection:
//!
//! ```text
//! cargo run -p loreforge-recorder --example fake_discord -- [port] [1=mira.ogg] [2=tobin.ogg]
//! LOREFORGE_DEV_DISCORD_URL=http://127.0.0.1:<port>/api/v10 cargo run -p loreforge-server --features dev-tools
//! ```
//!
//! It prints the bot token to enter. Then type `join 1`, `record 1`, `leave 2` or `stop 1`: the
//! numbers are the people, 1 Mira, 2 Tobin, 3 Sela and 4 a music bot. Whoever is in the voice channel
//! speaks the Opus packets of their file over and over, or 20 ms of nonsense.

#![allow(clippy::unwrap_used)]

#[path = "../tests/fake/mod.rs"]
mod fake;

use std::collections::BTreeMap;
use std::time::Duration;

#[tokio::main]
async fn main() {
    let mut port = 0;
    let mut sounds: BTreeMap<u64, Vec<Vec<u8>>> = BTreeMap::new();
    for argument in std::env::args().skip(1) {
        match argument.split_once('=') {
            Some((user, file)) => {
                sounds.insert(user.parse().unwrap(), packets(&std::fs::read(file).unwrap()));
            }
            None => port = argument.parse().unwrap(),
        }
    }
    let discord = fake::Discord::start_at(port).await;
    println!("API: {}\nToken: {}", discord.api, fake::TOKEN);

    let talking = discord.clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_millis(20));
        let mut number = 0;
        loop {
            tick.tick().await;
            let mut world = talking.world();
            let here: Vec<u64> = world.call.people.iter().map(|speaker| speaker.user).collect();
            for user in here {
                let nonsense = vec![vec![0x78, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11]];
                let packets = sounds.get(&user).unwrap_or(&nonsense);
                let packet = packets[number % packets.len()].clone();
                world.call.say(user, &packet, 0);
            }
            number += 1;
        }
    });

    let listening = tokio::task::spawn_blocking(move || {
        for line in std::io::stdin().lines() {
            let line = line.unwrap();
            let Some((what, who)) = line.trim().split_once(' ') else {
                continue;
            };
            let user: u64 = who.parse().unwrap();
            match what {
                "join" => discord.joins(user, fake::TABLE),
                "leave" => discord.leaves(user),
                command => discord.types(user, command),
            }
        }
    });
    listening.await.unwrap();
    // Without a terminal it runs until it is stopped.
    std::future::pending::<()>().await;
}

/// The Opus packets in an Ogg file, without its two headers.
fn packets(mut bytes: &[u8]) -> Vec<Vec<u8>> {
    let mut packets = vec![Vec::new()];
    while bytes.starts_with(b"OggS") {
        let (lacing, mut data) = bytes[27..].split_at(usize::from(bytes[26]));
        for length in lacing {
            let (segment, rest) = data.split_at(usize::from(*length));
            packets.last_mut().unwrap().extend(segment);
            if *length < 255 {
                packets.push(Vec::new());
            }
            data = rest;
        }
        bytes = data;
    }
    packets.pop();
    packets.split_off(2)
}
