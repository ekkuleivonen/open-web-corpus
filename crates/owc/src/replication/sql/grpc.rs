use std::sync::{Arc, Mutex};

use anyhow::{Result, ensure};
use bytes::{Bytes, BytesMut};
use futures::{StreamExt, TryStreamExt, stream};
use http_body_util::{BodyExt, BodyStream, StreamBody};
use hyper::{
    Request,
    body::{Frame, Incoming},
    server::conn::http2,
    service::service_fn,
};
use hyper_util::rt::{TokioExecutor, TokioIo};
use owc_query::distributed::{BoxCloneSyncChannel, MAX_MESSAGE, Worker, task_bytes};
use prost::Message;
use tonic::{Status, body::Body, transport::Channel};
use tower::ServiceExt;

use super::Wire;

const WORK_UNITS_END: &[u8] = &[0, 0, 0, 0, 2, 24, 1];
const SET: &str = "/worker.WorkerService/CoordinatorChannel";
const RUN: &str = "/worker.WorkerService/ExecuteTask";

#[derive(Clone, PartialEq, Message)]
struct Key {
    #[prost(bytes, tag = "1")]
    query: Vec<u8>,
    #[prost(uint64, tag = "2")]
    stage: u64,
    #[prost(uint64, tag = "3")]
    task: u64,
}

#[derive(Message)]
struct SetPlan {
    #[prost(message, required, tag = "1")]
    key: Key,
    #[prost(uint64, tag = "2")]
    tasks: u64,
    #[prost(bytes, tag = "3")]
    plan: Vec<u8>,
    #[prost(string, tag = "5")]
    target: String,
    #[prost(uint64, tag = "6")]
    started: u64,
}

#[derive(Message)]
struct Coordinator {
    #[prost(message, required, tag = "1")]
    set: SetPlan,
}

#[derive(Message)]
struct Execute {
    #[prost(message, required, tag = "1")]
    key: Key,
    #[prost(uint64, tag = "3")]
    end: u64,
    #[prost(message, required, tag = "6")]
    head: (),
}

#[derive(Clone)]
enum Slot {
    New,
    Assigned(Key),
    Running,
}

struct Gate {
    target: String,
    inputs: Vec<Slot>,
    max_tasks: usize,
}

impl Gate {
    fn new(target: String, inputs: usize, max_tasks: usize) -> Self {
        Self {
            target,
            max_tasks,
            inputs: vec![Slot::New; inputs],
        }
    }

    fn check(&mut self, path: &str, bytes: &[u8]) -> Result<()> {
        match path {
            SET => {
                let msg = Coordinator::decode(bytes)?;
                ensure!(msg.encode_to_vec() == bytes);
                let set = msg.set;
                ensure!((1..=self.inputs.len() as u64).contains(&set.key.stage));
                let slot = set.key.stage as usize - 1;
                ensure!(
                    matches!(self.inputs[slot], Slot::New)
                        && set.plan == task_bytes(slot)?
                        && set.target == self.target
                        && set.key.query.len() == 16
                        && set.key.task < set.tasks
                        && set.tasks <= self.max_tasks as u64
                );
                self.inputs[slot] = Slot::Assigned(set.key);
            }
            RUN => {
                let run = Execute::decode(bytes)?;
                ensure!(run.encode_to_vec() == bytes && run.end == 1);
                ensure!((1..=self.inputs.len() as u64).contains(&run.key.stage));
                let slot = run.key.stage as usize - 1;
                ensure!(matches!(&self.inputs[slot], Slot::Assigned(key) if key == &run.key));
                self.inputs[slot] = Slot::Running;
            }
            _ => anyhow::bail!("unassigned SQL operation"),
        }
        Ok(())
    }
}

async fn authorised(request: Request<Incoming>, gate: Arc<Mutex<Gate>>) -> Result<Request<Body>> {
    let (mut parts, body) = request.into_parts();
    let mut stream = body.into_data_stream();
    let mut frame = BytesMut::new();
    while frame.len() < 5 || frame.len() < 5 + u32::from_be_bytes(frame[1..5].try_into()?) as usize
    {
        let Some(next) = stream.try_next().await? else {
            anyhow::bail!("missing SQL task");
        };
        ensure!(frame.len() + next.len() <= 4096);
        frame.extend_from_slice(&next);
    }
    ensure!(frame[0] == 0);
    let size = 5 + u32::from_be_bytes(frame[1..5].try_into()?) as usize;
    let extra = frame.split_off(size);
    let tail: &[u8] = if parts.uri.path() == SET {
        WORK_UNITS_END
    } else {
        &[]
    };
    ensure!(tail.starts_with(&extra));
    gate.lock().unwrap().check(parts.uri.path(), &frame[5..])?;
    parts.headers.clear();
    parts
        .headers
        .insert("content-type", "application/grpc".parse()?);
    let first = stream::once(async move { Ok::<_, Status>(Frame::data(frame.freeze())) });
    let end = stream::once(async move {
        let mut left = &tail[extra.len()..];
        while let Some(chunk) = stream.next().await {
            let Ok(bytes) = chunk else {
                return Some(Err(Status::cancelled("SQL stream interrupted")));
            };
            let Some(rest) = left.strip_prefix(bytes.as_ref()) else {
                return Some(Err(Status::permission_denied("unexpected SQL message")));
            };
            left = rest;
        }
        None::<Result<Frame<Bytes>, Status>>
    })
    .filter_map(futures::future::ready);
    Ok(Request::from_parts(
        parts,
        Body::new(StreamBody::new(first.chain(end))),
    ))
}

pub(super) async fn serve(
    wire: Wire,
    worker: Worker,
    target: String,
    inputs: usize,
    max_tasks: usize,
) -> Result<()> {
    let gate = Arc::new(Mutex::new(Gate::new(target, inputs, max_tasks)));
    let service = worker
        .into_worker_server()
        .max_decoding_message_size(4096)
        .max_encoding_message_size(MAX_MESSAGE);
    let service = service_fn(move |request| {
        let gate = gate.clone();
        let worker = service.clone();
        async move {
            match authorised(request, gate).await {
                Ok(request) => worker.oneshot(request).await,
                Err(_) => Ok(Status::permission_denied("unassigned SQL task").into_http()),
            }
        }
    });
    http2::Builder::new(TokioExecutor::new())
        .max_concurrent_streams(2 * inputs as u32)
        .max_header_list_size(16 << 10)
        .serve_connection(TokioIo::new(wire), service)
        .await?;
    Ok(())
}

#[derive(Default)]
struct Messages {
    header: [u8; 5],
    filled: usize,
    remaining: usize,
}

impl Messages {
    fn check(&mut self, mut data: &[u8], limit: usize) -> Result<(), Status> {
        while !data.is_empty() {
            if self.remaining != 0 {
                let n = data.len().min(self.remaining);
                self.remaining -= n;
                data = &data[n..];
                continue;
            }
            let n = data.len().min(5 - self.filled);
            self.header[self.filled..self.filled + n].copy_from_slice(&data[..n]);
            self.filled += n;
            data = &data[n..];
            if self.filled == 5 {
                self.remaining = u32::from_be_bytes(self.header[1..].try_into().unwrap()) as usize;
                if self.header[0] != 0 || self.remaining > limit {
                    return Err(Status::resource_exhausted(
                        "SQL reply message limit exceeded",
                    ));
                }
                self.filled = 0;
            }
        }
        Ok(())
    }
}

fn bounded(body: Body, limit: usize) -> Body {
    let mut messages = Messages::default();
    Body::new(StreamBody::new(BodyStream::new(body).map(move |frame| {
        let frame = frame?;
        if let Some(data) = frame.data_ref() {
            messages.check(data, limit)?;
        }
        Ok::<_, Status>(frame)
    })))
}

pub(super) async fn channel(wire: Wire, buffer: usize) -> Result<BoxCloneSyncChannel> {
    let mut one = Some(wire);
    let channel = Channel::from_static("http://assigned.invalid")
        .connect_with_connector(tower::service_fn(move |_| {
            let wire = one.take();
            async move {
                wire.map(TokioIo::new)
                    .ok_or_else(|| std::io::Error::other("SQL stream interrupted"))
            }
        }))
        .await?;
    Ok(BoxCloneSyncChannel::new(channel.map_response(
        move |response: hyper::Response<Body>| {
            response.map(|body| bounded(body, MAX_MESSAGE.min(buffer)))
        },
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_split_header_cannot_reserve_an_oversized_reply_before_any_rows_arrive() {
        let mut frames = Messages::default();
        frames.check(&[0, 0, 0], 16).unwrap();
        frames.check(&[0, 2, 8, 1, 0, 0, 0, 0], 16).unwrap();
        assert!(frames.check(&[17], 16).is_err());
    }

    #[test]
    fn an_authenticated_caller_cannot_supply_a_plan_exchange_or_second_execution() -> Result<()> {
        let target = "http://assigned.invalid/";
        let mut gate = Gate::new(target.into(), 2, 13);
        let key = Key {
            query: vec![1; 16],
            stage: 1,
            task: 0,
        };
        let mut msg = Coordinator {
            set: SetPlan {
                key: key.clone(),
                tasks: 1,
                plan: b"untrusted plan".to_vec(),
                target: target.into(),
                started: 1,
            },
        };
        assert!(gate.check(SET, &msg.encode_to_vec()).is_err());
        msg.set.plan = task_bytes(1)?;
        assert!(gate.check(SET, &msg.encode_to_vec()).is_err());
        msg.set.plan = task_bytes(0)?;
        msg.set.target = "http://other.invalid/".into();
        assert!(gate.check(SET, &msg.encode_to_vec()).is_err());
        msg.set.target = target.into();
        gate.check(SET, &msg.encode_to_vec())?;
        assert!(gate.check(SET, &msg.encode_to_vec()).is_err());
        let mut run = Execute {
            key,
            end: u64::MAX,
            head: (),
        };
        assert!(gate.check(RUN, &run.encode_to_vec()).is_err());
        run.end = 1;
        let mut shuffle = run.encode_to_vec();
        shuffle.extend_from_slice(&[66, 0]);
        assert!(gate.check(RUN, &shuffle).is_err());
        gate.check(RUN, &run.encode_to_vec())?;
        assert!(gate.check(RUN, &run.encode_to_vec()).is_err());
        Ok(())
    }
}
