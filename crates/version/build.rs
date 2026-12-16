// Copyright 2025 ScopeDB <contact@scopedb.io>
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

use std::env;
use std::io;
use std::path::Path;
use std::process::Command;

use jiff::Timestamp;

const TIME_FORMAT: &str = "%Y-%m-%dT%H:%M:%SZ";

fn git(args: &[&str]) -> io::Result<String> {
    let output = Command::new("git")
        .arg("--no-optional-locks")
        .args(args)
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .env("TZ", "UTC")
        .output()?;
    if !output.status.success() {
        return Err(io::Error::other(
            String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout)
        .trim_end()
        .to_owned())
}

fn git_metadata() -> io::Result<()> {
    for name in ["HEAD", "refs/heads", "packed-refs", "index"] {
        let path = git(&["rev-parse", "--git-path", name])?;
        if Path::new(&path).exists() {
            println!("cargo::rerun-if-changed={path}");
        }
    }

    let branch = git(&["branch", "--show-current"])?;
    let branch = if branch.is_empty() {
        "(detached)"
    } else {
        &branch
    };
    let commit = git(&["rev-parse", "HEAD"])?;
    let clean = git(&["status", "--porcelain"])?.is_empty();
    let source_time = git(&[
        "log",
        "-1",
        "--format=%cd",
        "--date=format-local:%Y-%m-%dT%H:%M:%SZ",
    ])?;
    println!("cargo::rustc-env=PERCAS_GIT_BRANCH={branch}");
    println!("cargo::rustc-env=PERCAS_GIT_COMMIT_HASH={commit}");
    println!("cargo::rustc-env=PERCAS_GIT_CLEAN={clean}");
    println!("cargo::rustc-env=PERCAS_SOURCE_TIMESTAMP={source_time}");
    Ok(())
}

fn main() {
    println!("cargo::rustc-env=PERCAS_SOURCE_TIMESTAMP=");
    println!("cargo::rustc-env=PERCAS_BUILD_TIMESTAMP=");
    println!("cargo::rustc-env=PERCAS_RUSTC_VERSION=");
    println!("cargo::rustc-env=PERCAS_BUILD_TARGET=");
    println!("cargo::rustc-env=PERCAS_GIT_BRANCH=");
    println!("cargo::rustc-env=PERCAS_GIT_COMMIT_HASH=");
    println!("cargo::rustc-env=PERCAS_GIT_CLEAN=true");

    if let Err(err) = git_metadata() {
        println!("cargo::warning=failed to read Git build metadata: {err}");
    }

    println!("cargo::rerun-if-env-changed=SOURCE_DATE_EPOCH");
    let now = match env::var("SOURCE_DATE_EPOCH") {
        Ok(epoch) => {
            let seconds = epoch.parse().expect("invalid SOURCE_DATE_EPOCH");
            let timestamp =
                Timestamp::from_second(seconds).expect("SOURCE_DATE_EPOCH out of range");
            println!(
                "cargo::rustc-env=PERCAS_SOURCE_TIMESTAMP={}",
                timestamp.strftime(TIME_FORMAT)
            );
            timestamp
        }
        Err(_) => Timestamp::now(),
    };
    println!(
        "cargo::rustc-env=PERCAS_BUILD_TIMESTAMP={}",
        now.strftime(TIME_FORMAT)
    );

    println!("cargo::rerun-if-env-changed=RUSTC");
    if let Some(rustc) = env::var_os("RUSTC")
        && let Ok(output) = Command::new(rustc).arg("-V").output()
        && output.status.success()
    {
        let version = String::from_utf8_lossy(&output.stdout);
        println!("cargo::rustc-env=PERCAS_RUSTC_VERSION={}", version.trim());
    }
    if let Ok(target) = env::var("TARGET") {
        println!("cargo::rustc-env=PERCAS_BUILD_TARGET={target}");
    }
}
