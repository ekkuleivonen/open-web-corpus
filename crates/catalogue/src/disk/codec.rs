use minicbor::{Decoder, Encoder};
use prost::Message;
use raft::eraftpb::Entry;

pub fn encode<M: Message, W: minicbor::encode::Write, C>(
    message: &M,
    encoder: &mut Encoder<W>,
    _: &mut C,
) -> Result<(), minicbor::encode::Error<W::Error>> {
    encoder.bytes(&message.encode_to_vec())?;
    Ok(())
}

pub fn decode<M: Message + Default, C>(
    decoder: &mut Decoder<'_>,
    _: &mut C,
) -> Result<M, minicbor::decode::Error> {
    M::decode(decoder.bytes()?)
        .map_err(|_| minicbor::decode::Error::message("cannot read Raft data"))
}

pub mod entries {
    use super::*;

    pub fn encode<W: minicbor::encode::Write, C>(
        entries: &[Entry],
        encoder: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), minicbor::encode::Error<W::Error>> {
        encoder.array(entries.len() as u64)?;
        for entry in entries {
            super::encode(entry, encoder, ctx)?;
        }
        Ok(())
    }

    pub fn decode<C>(
        decoder: &mut Decoder<'_>,
        ctx: &mut C,
    ) -> Result<Vec<Entry>, minicbor::decode::Error> {
        let count = decoder
            .array()?
            .ok_or_else(|| minicbor::decode::Error::message("missing entry count"))?;
        (0..count).map(|_| super::decode(decoder, ctx)).collect()
    }
}
