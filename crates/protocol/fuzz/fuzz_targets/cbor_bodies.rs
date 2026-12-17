//! Decodes arbitrary bytes as every protocol body, and checks that whatever
//! decodes survives an encode and decode round trip unchanged.

#![no_main]

use libfuzzer_sys::fuzz_target;
use serde::Serialize;
use serde::de::DeserializeOwned;
use slashfs_protocol::cbor;
use slashfs_protocol::drive::{CreateDriveRequest, DriveRecord, Member};
use slashfs_protocol::entry::{Durable, Entry, EntryPage, PostEntriesRequest, PostEntriesResponse};
use slashfs_protocol::ErrorBody;

fn check<T>(data: &[u8])
where
    T: Serialize + DeserializeOwned + PartialEq + std::fmt::Debug,
{
    if let Ok(value) = cbor::from_slice::<T>(data) {
        let encoded = cbor::to_vec(&value).expect("decoded values encode");
        let again: T = cbor::from_slice(&encoded).expect("encoded values decode");
        assert_eq!(value, again);
    }
}

fuzz_target!(|data: &[u8]| {
    check::<Entry>(data);
    check::<EntryPage>(data);
    check::<PostEntriesRequest>(data);
    check::<PostEntriesResponse>(data);
    check::<Durable>(data);
    check::<CreateDriveRequest>(data);
    check::<DriveRecord>(data);
    check::<Member>(data);
    check::<ErrorBody>(data);
});
