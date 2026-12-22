//! Scalar dispatch and NumPy input normalization for the public wrappers.

use numpy::{PyArray1, PyUntypedArrayMethods};
use pyo3::{
    exceptions::PyRuntimeError,
    prelude::*,
    sync::PyOnceLock,
    types::{PyFloat, PyInt, PyTuple},
};

struct NumpyInputs {
    scalar_types: Py<PyTuple>,
    ndarray: Py<PyAny>,
    ascontiguousarray: Py<PyAny>,
    float64: Py<PyAny>,
}

fn numpy_inputs(py: Python<'_>) -> PyResult<&'static NumpyInputs> {
    static INPUTS: PyOnceLock<NumpyInputs> = PyOnceLock::new();
    INPUTS.get_or_try_init(py, || {
        let np = py.import("numpy")?;
        let scalar_types = PyTuple::new(
            py,
            [
                py.get_type::<PyFloat>().into_any(),
                py.get_type::<PyInt>().into_any(),
                np.getattr("floating")?,
                np.getattr("integer")?,
            ],
        )?;
        Ok(NumpyInputs {
            scalar_types: scalar_types.unbind(),
            ndarray: np.getattr("ndarray")?.unbind(),
            ascontiguousarray: np.getattr("ascontiguousarray")?.unbind(),
            float64: np.getattr("float64")?.unbind(),
        })
    })
}

pub(crate) fn is_scalar(arg: &Bound<'_, PyAny>) -> PyResult<bool> {
    if arg.is_instance_of::<PyFloat>() || arg.is_instance_of::<PyInt>() {
        return Ok(true);
    }
    let py = arg.py();
    let np = numpy_inputs(py)?;
    Ok(arg.is_instance(np.scalar_types.bind(py).as_any())?
        || (arg.is_instance(np.ndarray.bind(py))? && arg.getattr("ndim")?.eq(0)?))
}

pub(crate) fn scalar(arg: &Bound<'_, PyAny>) -> PyResult<f64> {
    if let Ok(float) = arg.cast_exact::<PyFloat>() {
        return Ok(float.value());
    }
    if arg.cast_exact::<PyInt>().is_ok() {
        return arg.extract();
    }
    // Calling float() preserves __float__ overrides on scalar subclasses.
    let py = arg.py();
    py.get_type::<PyFloat>()
        .call1((arg,))
        .and_then(|value| value.extract())
        .map_err(|err| {
            if err.is_instance_of::<PyRuntimeError>(py) {
                pyo3::exceptions::PyValueError::new_err(err.into_value(py))
            } else {
                err
            }
        })
}

pub(crate) fn array<'py>(arg: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyArray1<f64>>> {
    if let Ok(array) = arg.cast::<PyArray1<f64>>()
        && array.is_c_contiguous()
    {
        return Ok(array.clone());
    }

    let py = arg.py();
    let np = numpy_inputs(py)?;
    Ok(np
        .ascontiguousarray
        .bind(py)
        .call1((arg, np.float64.bind(py)))?
        .call_method0("ravel")?
        .cast_into::<PyArray1<f64>>()?)
}
