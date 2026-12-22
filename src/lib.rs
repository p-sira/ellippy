/*
 * EllipPy is licensed under The 3-Clause BSD, see LICENSE.
 * Copyright 2025 Sira Pornsiriprasert <code@psira.me>
 */

use numpy::{PyArray1, PyArrayMethods};
use pyo3::{IntoPyObjectExt, exceptions::PyValueError, prelude::*};

use rayon::prelude::*;

mod execution;
mod inputs;
mod thresholds;

// Both paths call the same scalar kernel and preserve input order. Keeping
// dispatch here makes thresholds part of the Python wheel's source snapshot.
fn chunk_size(n: usize) -> usize {
    // Leave several chunks per worker for load balancing while keeping
    // scheduling and cancellation checks out of the per-element loop.
    n.div_ceil(rayon::current_num_threads() * 4).max(64)
}

fn batch(
    n: usize,
    parallel: bool,
    f: impl Fn(usize) -> Result<f64, ellip::StrErr> + Sync + Send,
) -> Result<Vec<f64>, ellip::StrErr> {
    if parallel {
        let mut out = vec![0.0; n];
        let chunk_size = chunk_size(n);
        out.par_chunks_mut(chunk_size)
            .enumerate()
            .try_for_each(|(chunk, values)| {
                for (offset, value) in values.iter_mut().enumerate() {
                    *value = f(chunk * chunk_size + offset)?;
                }
                Ok(())
            })?;
        Ok(out)
    } else {
        // Explicit loop: exact capacity and no per-element `GenericShunt`
        // adapter, which kept the serial path slower than zipped iterators.
        let mut out = Vec::with_capacity(n);
        for i in 0..n {
            out.push(f(i)?);
        }
        Ok(out)
    }
}

fn batch_pair(
    n: usize,
    parallel: bool,
    f: impl Fn(usize) -> Result<(f64, f64), ellip::StrErr> + Sync + Send,
) -> Result<(Vec<f64>, Vec<f64>), ellip::StrErr> {
    let mut ks = vec![0.0; n];
    let mut es = vec![0.0; n];
    if parallel {
        let chunk_size = chunk_size(n);
        ks.par_chunks_mut(chunk_size)
            .zip(es.par_chunks_mut(chunk_size))
            .enumerate()
            .try_for_each(|(chunk, (ks, es))| {
                for (offset, (k, e)) in ks.iter_mut().zip(es).enumerate() {
                    (*k, *e) = f(chunk * chunk_size + offset)?;
                }
                Ok(())
            })?;
    } else {
        for (i, (k, e)) in ks.iter_mut().zip(&mut es).enumerate() {
            (*k, *e) = f(i)?;
        }
    }
    Ok((ks, es))
}

macro_rules! compute_batch {
    ($batch:ident, $py:expr, $func:ident, $n:expr, [$($arg:ident),+]) => {{
        $(if $arg.len() != $n {
            return Err(PyValueError::new_err(concat!(stringify!($func), ": All arguments must have the same length.")));
        })+
        // Re-slice to `n` so the optimizer can drop per-element bounds checks.
        $(let $arg = &$arg[..$n];)+
        let thresholds = thresholds::$func;
        let parallel = execution::should_parallel($n >= thresholds.0);
        let work = || $batch($n, parallel, |i| ellip::$func($($arg[i]),+));
        if execution::should_detach($n >= thresholds.1) {
            $py.detach(work)
        } else {
            work()
        }
    }};
}

macro_rules! entry_point {
    ($batch:ident, $func:ident, [$($arg:ident),+], $convert:expr) => {
        #[pyfunction]
        fn $func<'py>(
            py: Python<'py>,
            $($arg: &Bound<'py, PyAny>),+
        ) -> PyResult<Bound<'py, PyAny>> {
            if $(inputs::is_scalar($arg)?)&&+ {
                return ellip::$func($(inputs::scalar($arg)?),+)
                    .map_err(PyValueError::new_err)?
                    .into_bound_py_any(py);
            }

            $(let $arg = inputs::array($arg)?;)+
            $(let $arg = $arg.try_readonly().map_err(|e| PyValueError::new_err(e.to_string()))?;)+
            $(let $arg = $arg.as_slice().map_err(|_| PyValueError::new_err("Expected contiguous arrays"))?;)+
            let n = impl_py!(@first_len $($arg),+);
            let result = compute_batch!($batch, py, $func, n, [$($arg),+])
                .map_err(PyValueError::new_err)?;
            ($convert)(py, result).into_bound_py_any(py)
        }
    };
}

macro_rules! impl_py {
    (
        $($rfunc:ident : [$($rargs:ident),+]),* $(,)? ;
        @return_tuple
        $($tfunc:ident : [$($targs:ident),+]),* $(,)?
    ) => {
        $(entry_point!(batch, $rfunc, [$($rargs),+], |py, out| PyArray1::from_vec(py, out));)*
        $(entry_point!(batch_pair, $tfunc, [$($targs),+], |py, (ks, es)| (
            PyArray1::from_vec(py, ks),
            PyArray1::from_vec(py, es),
        ));)*

        #[pymodule(gil_used = false)]
        #[pyo3(name = "ellippy_binding")]
        fn ellippy_binding(m: &Bound<'_, PyModule>) -> PyResult<()> {
            $(
                m.add_function(wrap_pyfunction!($rfunc, m)?)?;
            )*
            $(
                m.add_function(wrap_pyfunction!($tfunc, m)?)?;
            )*
            #[cfg(feature = "threshold-calibration")]
            {
                m.add_function(wrap_pyfunction!(execution::_set_threshold_calibration, m)?)?;
                m.add_function(wrap_pyfunction!(execution::_threshold_calibration_state, m)?)?;
            }
            Ok(())
        }
    };

    // Helper: length of first argument slice.
    (@first_len $head:ident $(, $tail:ident)*) => { $head.len() };
}

// Per-function Rayon and interpreter thresholds live in thresholds.rs.
impl_py!(
    ellipk: [m],
    ellipe: [m],
    ellipf: [phi, m],
    ellipeinc: [phi, m],
    ellippi: [n, m],
    ellippiinc: [phi, n, m],
    ellippiinc_bulirsch: [phi, n, m],
    ellipd: [m],
    ellipdinc: [phi, m],
    cel: [kc, p, a, b],
    cel1: [kc],
    cel2: [kc, a, b],
    cel3: [kc, p],
    el1: [x, kc],
    el2: [x, kc, a, b],
    el3: [x, kc, p],
    elliprf: [x, y, z],
    elliprg: [x, y, z],
    elliprj: [x, y, z, p],
    elliprc: [x, y],
    elliprd: [x, y, z],
    jacobi_zeta: [phi, m],
    heuman_lambda: [phi, m]
    ;
    @return_tuple
    ellipke: [m]
);
