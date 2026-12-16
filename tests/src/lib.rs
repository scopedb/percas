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

use std::net::SocketAddr;
use std::process::ExitCode;
use std::sync::Arc;

use mea::shutdown::ShutdownSend;
use percas_client::Client;
use percas_client::ClientBuilder;
use percas_core::Config;
use percas_core::Runtime;
use percas_core::ServerConfig;
use percas_core::StorageConfig;
use percas_core::StorageEngine;
use percas_core::TelemetryConfig;
use percas_core::default_cluster_id;
use percas_core::default_disk_capacity;
use percas_core::make_runtime;
use percas_server::server::ServerState;
use percas_server::server::make_acceptor_and_advertise_url;
use percas_server::telemetry;
use uuid::Uuid;

fn make_test_name<TestFn>() -> String {
    let replacer = regex::Regex::new(r"[^a-zA-Z0-9]").unwrap();
    let test_name = std::any::type_name::<TestFn>()
        .rsplit("::")
        .find(|part| *part != "{{closure}}")
        .unwrap();
    replacer.replace_all(test_name, "_").to_string()
}

struct TestServerState {
    pub server_state: ServerState,
    ctx: Arc<percas_server::PercasContext>,
    shutdown_tx: ShutdownSend,
    #[expect(dead_code)]
    drop_guards: Vec<Box<dyn Send + Sync + 'static>>,
}

impl TestServerState {
    pub async fn shutdown(self) {
        self.shutdown_tx.shutdown();
        self.server_state.await_shutdown().await.unwrap();
    }
}

fn start_test_server(test_name: &str, rt: &Runtime) -> Option<TestServerState> {
    let node_id = Uuid::now_v7();
    let service_name = format!("test_harness:{test_name}").leak();

    let temp_dir = tempfile::tempdir().unwrap();
    let listen_addr = SocketAddr::from(([0, 0, 0, 0], 0));

    let config = Config {
        server: ServerConfig {
            dir: temp_dir.path().to_path_buf(),
            listen_data_addr: listen_addr,
            advertise_data_addr: None,
            listen_ctrl_addr: listen_addr,
            advertise_ctrl_addr: None,
            initial_peers: vec![],
            cluster_id: default_cluster_id(),
            request_limits: Default::default(),
        },
        storage: StorageConfig {
            cache2: None,
            data_dir: temp_dir.path().to_path_buf().join("data"),
            disk_capacity: default_disk_capacity(),
            memory_capacity: bytesize::ByteSize::gib(1).into(),
        },
        telemetry: TelemetryConfig {
            logs: Default::default(),
            traces: None,
            metrics: None,
        },
    };

    let mut drop_guards = telemetry::init(rt, service_name, node_id, config.telemetry);
    let (shutdown_tx, shutdown_rx) = mea::shutdown::new_pair();
    let (server_state, ctx) = rt.block_on(async move {
        let engine = StorageEngine::try_new(rt, &config.storage).await.unwrap();
        let ctx = Arc::new(percas_server::PercasContext::new(engine));

        let (data_acceptor, advertise_data_url) =
            make_acceptor_and_advertise_url(listen_addr, None)
                .await
                .unwrap();

        let (ctrl_acceptor, advertise_ctrl_url) =
            make_acceptor_and_advertise_url(listen_addr, None)
                .await
                .unwrap();

        let (gossip_state, gossip_futs) = percas_server::server::start_gossip(
            rt,
            shutdown_rx.clone(),
            config.server,
            node_id,
            ctrl_acceptor,
            advertise_data_url.clone(),
            advertise_ctrl_url.clone(),
        )
        .await
        .unwrap();

        let server_state = percas_server::server::start_server(
            rt,
            shutdown_rx,
            ctx.clone(),
            data_acceptor,
            advertise_data_url,
            advertise_ctrl_url,
            gossip_state,
            gossip_futs,
        )
        .await
        .unwrap();
        (server_state, ctx)
    });

    drop_guards.push(Box::new(temp_dir));
    Some(TestServerState {
        server_state,
        ctx,
        shutdown_tx,
        drop_guards,
    })
}

pub struct Testkit {
    pub client: Client,
    ctx: Arc<percas_server::PercasContext>,
}

impl Testkit {
    pub async fn put(&self, key: &str, value: &[u8]) {
        for attempt in 0..=8 {
            match self.client.put(key, value).await {
                Ok(_) => return,
                Err(percas_client::Error::TooManyRequests) if attempt < 8 => self.drain().await,
                Err(error) => panic!("{error}"),
            }
        }
    }

    pub async fn delete(&self, key: &str) {
        for attempt in 0..=8 {
            match self.client.delete(key).await {
                Ok(_) => return,
                Err(percas_client::Error::TooManyRequests) if attempt < 8 => self.drain().await,
                Err(error) => panic!("{error}"),
            }
        }
    }

    pub async fn drain(&self) {
        self.ctx.engine().drain().await.unwrap();
    }
}

pub fn harness<T, Fut>(test: impl Send + FnOnce(Testkit) -> Fut) -> ExitCode
where
    T: std::process::Termination,
    Fut: Send + Future<Output = T>,
{
    let rt = make_runtime("test_runtime", "test_thread", 4);

    let test_name = make_test_name::<Fut>();
    let Some(state) = start_test_server(&test_name, &rt) else {
        return ExitCode::SUCCESS;
    };

    rt.block_on(async move {
        let client = ClientBuilder::new(
            state.server_state.advertise_data_url().to_string(),
            state.server_state.advertise_ctrl_url().to_string(),
        )
        .build()
        .unwrap();

        let exit_code = test(Testkit {
            client,
            ctx: state.ctx.clone(),
        })
        .await
        .report();

        state.shutdown().await;
        exit_code
    })
}

pub fn render_hex<T: AsRef<[u8]>>(data: T) -> String {
    let config = pretty_hex::HexConfig {
        width: 8,
        group: 0,
        ..Default::default()
    };
    format!(
        "{:?}",
        pretty_hex::PrettyHex::hex_conf(&data.as_ref(), config)
    )
}
