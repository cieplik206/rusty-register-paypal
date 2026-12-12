// Submits PayPal Standard's form by itself, unless the shopper just cancelled on PayPal.
(function () {
    'use strict';

    var form = document.querySelector('[data-paypal-standard-form][data-auto-submit]');

    if (form) {
        form.submit();
    }
})();
