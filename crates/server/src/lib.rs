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

pub mod middleware;
pub mod scheduled;
pub mod server;
pub mod telemetry;

pub struct PercasContext {
    engine: percas_core::StorageEngine,
    request_limits: percas_core::RequestLimits,
}

impl PercasContext {
    pub fn new(engine: percas_core::StorageEngine) -> Self {
        Self {
            engine,
            request_limits: Default::default(),
        }
    }

    pub fn engine(&self) -> &percas_core::StorageEngine {
        &self.engine
    }

    pub fn with_request_limits(mut self, limits: percas_core::RequestLimits) -> Self {
        self.request_limits = limits;
        self
    }
}

#[derive(Debug)]
pub struct ServerError(String);

impl std::fmt::Display for ServerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ServerError {}
