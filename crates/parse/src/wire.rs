pub(crate) mod character_set {
    use encoding_rs::{Encoding, REPLACEMENT};
    use minicbor::decode::Error as DecodeError;
    use minicbor::encode::{Error as EncodeError, Write};
    use minicbor::{Decoder, Encoder};

    pub fn encode<C, W: Write>(
        character_set: &&'static Encoding,
        encoder: &mut Encoder<W>,
        _: &mut C,
    ) -> Result<(), EncodeError<W::Error>> {
        encoder.str(character_set.name())?.ok()
    }

    pub fn decode<C>(
        decoder: &mut Decoder<'_>,
        _: &mut C,
    ) -> Result<&'static Encoding, DecodeError> {
        Ok(Encoding::for_label(decoder.str()?.as_bytes()).unwrap_or(REPLACEMENT))
    }
}

pub(crate) mod address {
    use minicbor::decode::Error as DecodeError;
    use minicbor::encode::{Error as EncodeError, Write};
    use minicbor::{Decoder, Encoder};
    use url::Url;

    pub fn encode<C, W: Write>(
        address: &Url,
        encoder: &mut Encoder<W>,
        _: &mut C,
    ) -> Result<(), EncodeError<W::Error>> {
        encoder.str(address.as_str())?.ok()
    }

    pub fn decode<C>(decoder: &mut Decoder<'_>, _: &mut C) -> Result<Url, DecodeError> {
        Url::parse(decoder.str()?).map_err(DecodeError::message)
    }
}
