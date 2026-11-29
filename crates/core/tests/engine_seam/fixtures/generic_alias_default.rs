//! A type parameter whose default is an engine enum names it wherever the parameter is left out.
use datarig_core::sql::dialect::Dialect;
use std::marker::PhantomData;

type Identity<T = Dialect> = T;

struct Holder<T>(PhantomData<T>);

type Held<U = Holder<Dialect>> = U;

type Plain<T> = T;
