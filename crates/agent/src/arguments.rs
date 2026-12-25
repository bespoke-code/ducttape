//! The JSON arguments of a tool call, taken one by one. What stays at the end
//! is an error, so a misspelt name is not silently ignored.

use serde_json::{Map, Value};
use stitch_application::PhotoRef;
use stitch_domain::{CropSelection, CurvePoint};

pub(crate) type Parsed<T> = Result<T, String>;

pub(crate) struct Arguments {
    /// Where the fields are, for error texts.
    place: String,
    fields: Map<String, Value>,
}

impl Arguments {
    pub(crate) fn new(value: Value) -> Parsed<Self> {
        Self::within("arguments", value)
    }

    fn within(place: &str, value: Value) -> Parsed<Self> {
        let fields = match value {
            Value::Object(fields) => fields,
            Value::Null => Map::new(),
            _ => return Err(format!("{place} must be an object")),
        };
        Ok(Self {
            place: place.to_owned(),
            fields,
        })
    }

    /// A field that is there and not null.
    pub(crate) fn take(&mut self, name: &str) -> Option<Value> {
        self.fields.remove(name).filter(|value| !value.is_null())
    }

    fn read<T>(
        &mut self,
        name: &str,
        expected: &str,
        read: impl FnOnce(&Value) -> Option<T>,
    ) -> Parsed<Option<T>> {
        self.take(name)
            .map(|value| read(&value).ok_or_else(|| format!("{name} must be {expected}")))
            .transpose()
    }

    pub(crate) fn text(&mut self, name: &str) -> Parsed<Option<String>> {
        self.read(name, "a text", |value| value.as_str().map(str::to_owned))
    }

    pub(crate) fn flag(&mut self, name: &str) -> Parsed<Option<bool>> {
        self.read(name, "true or false", Value::as_bool)
    }

    pub(crate) fn number(&mut self, name: &str) -> Parsed<Option<f32>> {
        self.read(name, "a number", |value| {
            value.as_f64().map(|number| number as f32)
        })
    }

    pub(crate) fn whole<T: TryFrom<u64>>(&mut self, name: &str) -> Parsed<Option<T>> {
        self.read(name, "a whole number", whole)
    }

    pub(crate) fn list<T>(
        &mut self,
        name: &str,
        expected: &str,
        read: impl Fn(&Value) -> Option<T>,
    ) -> Parsed<Vec<T>> {
        let list = self.read(name, expected, |value| {
            value.as_array()?.iter().map(read).collect()
        })?;
        Ok(list.unwrap_or_default())
    }

    pub(crate) fn wholes<T: TryFrom<u64>>(&mut self, name: &str) -> Parsed<Vec<T>> {
        self.list(name, "a list of whole numbers", whole)
    }

    pub(crate) fn object(&mut self, name: &str) -> Parsed<Option<Self>> {
        self.take(name)
            .map(|value| Self::within(name, value))
            .transpose()
    }

    pub(crate) fn photo(&mut self, name: &str) -> Parsed<Option<PhotoRef>> {
        self.read(name, PHOTO, photo)
    }

    pub(crate) fn photos(&mut self, name: &str) -> Parsed<Vec<PhotoRef>> {
        self.list(name, &format!("a list where each photo is {PHOTO}"), photo)
    }

    pub(crate) fn area(&mut self, name: &str) -> Parsed<Option<CropSelection>> {
        self.object(name)?
            .map(|mut edges| {
                let mut edge = |side: &str| required(side, edges.number(side)?);
                let area = CropSelection {
                    left: edge("left")?,
                    top: edge("top")?,
                    right: edge("right")?,
                    bottom: edge("bottom")?,
                };
                edges.finish()?;
                Ok(area)
            })
            .transpose()
    }

    pub(crate) fn points(&mut self, name: &str) -> Parsed<Option<Vec<CurvePoint>>> {
        self.read(name, "a list of [x, y] points", |value| {
            value.as_array()?.iter().map(point).collect()
        })
    }

    pub(crate) fn finish(self) -> Parsed<()> {
        match self.fields.keys().next() {
            Some(name) => Err(format!("{} has no field {name:?}", self.place)),
            None => Ok(()),
        }
    }
}

pub(crate) fn required<T>(name: &str, value: Option<T>) -> Parsed<T> {
    value.ok_or_else(|| format!("{name} is missing"))
}

fn whole<T: TryFrom<u64>>(value: &Value) -> Option<T> {
    T::try_from(value.as_u64()?).ok()
}

fn point(value: &Value) -> Option<CurvePoint> {
    let [x, y] = value.as_array()?.as_slice() else {
        return None;
    };
    Some(CurvePoint {
        x: x.as_f64()? as f32,
        y: y.as_f64()? as f32,
    })
}

const PHOTO: &str = "{\"frame\": number} or {\"panorama\": id}";

fn photo(value: &Value) -> Option<PhotoRef> {
    let fields = value.as_object().filter(|fields| fields.len() == 1)?;
    match (fields.get("frame"), fields.get("panorama")) {
        (Some(frame), None) => whole(frame).map(PhotoRef::Frame),
        (None, Some(id)) => whole(id).map(PhotoRef::Panorama),
        _ => None,
    }
}
